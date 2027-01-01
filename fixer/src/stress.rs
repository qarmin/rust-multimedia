//! `mmfix make` and `mmfix check`: damaged copies of a healthy file, and a table of what repairing each of them did.

use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
    time::Duration,
};

use log::{info, warn};
use serde::Serialize;

use crate::{
    health::{Health, measure},
    how::How,
    kind::Kind,
    manifest::{self, Entry, Manifest},
    pictures::Originals,
    repair::CopyResult,
    runner::{End, Job, Ran, log_path, run},
    table::{Row, markdown, percent, text},
    verdict::{Verdict, judge},
};

pub const REPORT_NAME: &str = "report.md";
pub const RESULTS_NAME: &str = "results.json";
pub const LOG_NAME: &str = "check.log";
const PICTURES_NAME: &str = "original.pictures.json";
pub const FIXED_DIR: &str = "fixed";

/// What a run found, to add up over many files.
pub struct Summary {
    pub counts: BTreeMap<Verdict, usize>,
    /// Names of the copies whose verdict needs a look.
    pub bad: Vec<String>,
}

pub struct CheckOptions {
    pub jobs: usize,
    pub timeout: Duration,
    pub how: How,
}

#[derive(Debug, Serialize)]
struct Finished {
    name: String,
    damage: String,
    size: u64,
    verdict: Verdict,
    before: Option<Health>,
    result: Option<CopyResult>,
    problem: Option<String>,
    milliseconds: u64,
    log: PathBuf,
}

pub fn kind_of(path: &Path, forced: Option<Kind>) -> Result<Kind, String> {
    forced.or_else(|| Kind::of_path(path)).ok_or_else(|| {
        format!(
            "{}: cannot tell audio, image or video from the extension, say it with --kind",
            path.display()
        )
    })
}

/// Runs every copy of the manifest in `directory`; the results are written next to the copies.
pub fn check(directory: &Path, manifest: &Manifest, options: &CheckOptions) -> Result<Summary, String> {
    let original = manifest
        .original
        .is_file()
        .then(|| measure(manifest.kind, &manifest.original));
    let pictures = original
        .as_ref()
        .filter(|_| manifest.kind != Kind::Audio)
        .and_then(|_| save_pictures(manifest.kind, &manifest.original, directory));
    let original_text = original
        .as_ref()
        .map_or_else(|| "missing".to_owned(), ToString::to_string);
    let total = manifest.entries.len();
    let message = format!(
        "{total} copies of {} ({}), original: {original_text}; {} at a time, {} s each at most",
        manifest.original.display(),
        manifest.kind.name(),
        options.jobs,
        options.timeout.as_secs()
    );
    info!("{message}");
    let next = AtomicUsize::new(0);
    let done = AtomicUsize::new(0);
    let finished: Mutex<Vec<Option<Finished>>> = Mutex::new((0..total).map(|_| None).collect());
    thread::scope(|scope| {
        for _ in 0..options.jobs.clamp(1, total.max(1)) {
            scope.spawn(|| {
                loop {
                    let index = next.fetch_add(1, Ordering::SeqCst);
                    let Some(entry) = manifest.entries.get(index) else {
                        break;
                    };
                    info!("{}: start ({})", entry.name, entry.damage);
                    let result = one(manifest.kind, entry, directory, pictures.as_deref(), options);
                    let line = format!(
                        "{} -> {} in {} ms, log {}",
                        entry.name,
                        result.verdict,
                        result.milliseconds,
                        result.log.display()
                    );
                    info!("{line}");
                    let number = done.fetch_add(1, Ordering::SeqCst) + 1;
                    info!(
                        "[{number}/{total}] {} {} {} ms",
                        entry.name, result.verdict, result.milliseconds
                    );
                    if let Some(slot) = finished.lock().unwrap_or_else(PoisonError::into_inner).get_mut(index) {
                        *slot = Some(result);
                    }
                }
            });
        }
    });
    let finished: Vec<Finished> = finished
        .into_inner()
        .unwrap_or_else(PoisonError::into_inner)
        .into_iter()
        .flatten()
        .collect();
    let rows: Vec<Row> = finished.iter().map(|result| row(result, original.as_ref())).collect();
    let table = text(&rows);
    print!("{table}");
    write_results(directory, manifest, original_text.as_str(), &finished, &rows)?;
    let bad: Vec<&str> = finished
        .iter()
        .filter(|result| result.verdict.is_bad())
        .map(|result| result.name.as_str())
        .collect();
    info!("{} of {total} need a look: {}", bad.len(), bad.join(", "));
    info!(
        "results in {}, logs of copies in {}",
        directory.join(REPORT_NAME).display(),
        directory.join("logs").display()
    );
    log_slowest(&finished);
    let mut counts = BTreeMap::new();
    for result in &finished {
        *counts.entry(result.verdict).or_insert(0) += 1;
    }
    Ok(Summary {
        counts,
        bad: finished
            .iter()
            .filter(|result| result.verdict.is_bad())
            .map(|result| result.name.clone())
            .collect(),
    })
}

fn log_slowest(finished: &[Finished]) {
    const COUNT: usize = 3;
    let mut slowest: Vec<_> = finished.iter().collect();
    slowest.sort_by_key(|result| std::cmp::Reverse(result.milliseconds));
    let names = slowest.iter().take(COUNT);
    let names: Vec<_> = names
        .map(|result| format!("{} {:.1} s", result.name, result.milliseconds as f64 / 1000.0))
        .collect();
    info!("slowest: {}", names.join(", "));
}

/// Digests of the pictures of the original, for the workers.
fn save_pictures(kind: Kind, original: &Path, directory: &Path) -> Option<PathBuf> {
    let path = directory.join(PICTURES_NAME);
    let saved = Originals::of_file(kind, original).and_then(|originals| match originals {
        Some(originals) => originals.save(&path).map(|()| true),
        None => Ok(false),
    });
    match saved {
        Ok(is_there) => is_there.then_some(path),
        Err(error) => {
            warn!("pictures are not compared with the original: {error}");
            None
        }
    }
}

fn one(kind: Kind, entry: &Entry, directory: &Path, pictures: Option<&Path>, options: &CheckOptions) -> Finished {
    let log = log_path(directory, &entry.name);
    let output_dir = directory.join(FIXED_DIR);
    let job = Job {
        kind,
        file: &entry.file,
        output_dir: &output_dir,
        log: &log,
        pictures,
        how: &options.how,
        timeout: options.timeout,
    };
    let (Ran { before, end }, elapsed) = run(&job);
    let milliseconds = elapsed.as_millis() as u64;
    let (verdict, result, problem) = match end {
        End::Done(result) => (judge(&result), Some(*result), None),
        End::TimedOut => (
            Verdict::Hangs,
            None,
            Some(format!("no end after {} s", options.timeout.as_secs())),
        ),
        End::Died(how) => (Verdict::Crashed, None, Some(how)),
    };
    Finished {
        name: entry.name.clone(),
        damage: entry.damage.clone(),
        size: entry.size,
        verdict,
        before: result.as_ref().map(|result| result.before.clone()).or(before),
        result,
        problem,
        milliseconds,
        log,
    }
}

fn row(finished: &Finished, original: Option<&Health>) -> Row {
    let share = |health: Option<&Health>| match (health, original) {
        (Some(health), Some(original)) => percent(health.units, original.units),
        _ => "-".to_owned(),
    };
    let after = finished.result.as_ref().and_then(|result| result.after.as_ref());
    let repair = finished.result.as_ref().map_or_else(
        || finished.problem.clone().unwrap_or_default(),
        |result| format!("{} ({})", result.attempt.status.name(), result.attempt.method),
    );
    Row {
        cells: [
            finished.name.clone(),
            finished
                .before
                .as_ref()
                .map_or_else(|| "?".to_owned(), ToString::to_string),
            share(finished.before.as_ref()),
            repair,
            after.map_or_else(|| "no output".to_owned(), ToString::to_string),
            after.map_or_else(|| "-".to_owned(), |after| share(Some(after))),
            finished.verdict.to_string(),
            finished.milliseconds.to_string(),
        ],
    }
}

fn write_results(
    directory: &Path,
    manifest: &Manifest,
    original: &str,
    finished: &[Finished],
    rows: &[Row],
) -> Result<(), String> {
    let mut report = format!(
        "# mmfix check\n\n- original: `{}` ({}), {original}\n- seed: {}\n- copies: {}\n\n",
        manifest.original.display(),
        manifest.kind.name(),
        manifest.seed,
        finished.len()
    );
    report.push_str(&markdown(rows));
    report.push_str("\n## What was done to the copies\n\n");
    for result in finished {
        let _written = writeln!(
            report,
            "- **{}** {} ({} bytes), log `{}`",
            result.name,
            result.damage,
            result.size,
            result.log.display()
        );
        if let Some(problem) = &result.problem {
            let _written = writeln!(report, "  - {problem}");
        }
    }
    let write = |name: &str, content: &[u8]| {
        fs::write(directory.join(name), content).map_err(|error| format!("{name}: {error}"))
    };
    write(REPORT_NAME, report.as_bytes())?;
    let json = serde_json::to_vec_pretty(finished).map_err(|error| error.to_string())?;
    write(RESULTS_NAME, &json)
}

pub fn only_names(manifest: &mut Manifest, only: &[String]) -> Result<(), String> {
    if only.is_empty() {
        return Ok(());
    }
    let wanted = manifest::select(only)?;
    manifest
        .entries
        .retain(|entry| wanted.iter().any(|variant| variant.name == entry.name));
    Ok(())
}
