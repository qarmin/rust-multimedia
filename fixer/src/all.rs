//! `mmfix all`: makes healthy samples of many formats, damages each of them in every way, repairs the copies and adds the results up.

use std::{collections::BTreeMap, fmt::Write as _, fs, path::PathBuf};

use handsome_logger::LevelFilter;
use log::{info, warn};

use crate::{
    kind::Kind,
    logging, manifest, samples,
    stress::{self, CheckOptions},
    verdict::Verdict,
};

pub const LOG_NAME: &str = "all.log";
pub const SUMMARY_NAME: &str = "summary.md";
const SAMPLES_DIR: &str = "samples";

pub struct AllOptions {
    pub directory: PathBuf,
    pub kinds: Vec<Kind>,
    pub samples: Vec<String>,
    pub from: Option<PathBuf>,
    pub only: Vec<String>,
    pub seed: u64,
    pub check: CheckOptions,
}

struct Input {
    name: String,
    kind: Kind,
    path: PathBuf,
}

struct Line {
    name: String,
    kind: Kind,
    counts: BTreeMap<Verdict, usize>,
    bad: Vec<String>,
    failure: Option<String>,
}

/// Healthy files to damage: those of `--from`, or the generated samples that were asked for.
fn inputs(options: &AllOptions) -> Result<Vec<Input>, String> {
    let wanted = |name: &str, kind: Kind| {
        (options.kinds.is_empty() || options.kinds.contains(&kind))
            && (options.samples.is_empty() || options.samples.iter().any(|sample| sample.eq_ignore_ascii_case(name)))
    };
    if let Some(from) = &options.from {
        let mut files: Vec<PathBuf> = fs::read_dir(from)
            .map_err(|error| format!("{}: {error}", from.display()))?
            .filter_map(|entry| Some(entry.ok()?.path()))
            .filter(|path| path.is_file())
            .collect();
        files.sort();
        return Ok(files
            .into_iter()
            .filter_map(|path| {
                let kind = Kind::of_path(&path)?;
                let name = path.file_stem()?.to_string_lossy().into_owned();
                wanted(&name, kind).then_some(Input { name, kind, path })
            })
            .collect());
    }
    let folder = options.directory.join(SAMPLES_DIR);
    fs::create_dir_all(&folder).map_err(|error| format!("{}: {error}", folder.display()))?;
    let mut inputs = Vec::new();
    for sample in samples::samples()
        .iter()
        .filter(|sample| wanted(sample.name, sample.kind))
    {
        info!("sample {} ({})", sample.name, sample.kind.name());
        match samples::make(sample, &folder) {
            Some(path) => inputs.push(Input {
                name: sample.name.to_owned(),
                kind: sample.kind,
                path,
            }),
            None => warn!("sample {} skipped, ffmpeg cannot make it", sample.name),
        }
    }
    Ok(inputs)
}

/// True when no copy of any sample needs a look.
pub fn run(options: &AllOptions) -> Result<bool, String> {
    fs::create_dir_all(&options.directory).map_err(|error| format!("{}: {error}", options.directory.display()))?;
    logging::init(Some(&options.directory.join(LOG_NAME)), LevelFilter::Info);
    manifest::select(&options.only)?;
    let inputs = inputs(options)?;
    if inputs.is_empty() {
        return Err("nothing to damage: no sample matches, or ffmpeg is missing".to_owned());
    }
    let mut lines = Vec::new();
    for (index, input) in inputs.iter().enumerate() {
        info!(
            "=== [{}/{}] {} ({}) ===",
            index + 1,
            inputs.len(),
            input.name,
            input.kind.name()
        );
        info!("sample {} from {}", input.name, input.path.display());
        lines.push(one(input, options));
    }
    let summary = summary(&lines);
    println!("\n{summary}");
    let path = options.directory.join(SUMMARY_NAME);
    fs::write(&path, &summary).map_err(|error| format!("{}: {error}", path.display()))?;
    info!(
        "summary in {}, every sample has its own report.md and logs/ below {}",
        path.display(),
        options.directory.display()
    );
    Ok(lines.iter().all(|line| line.bad.is_empty() && line.failure.is_none()))
}

fn one(input: &Input, options: &AllOptions) -> Line {
    let directory = options.directory.join(&input.name);
    let result = manifest::write(&input.path, input.kind, &directory, options.seed, &options.only)
        .and_then(|manifest| stress::check(&directory, &manifest, &options.check));
    let mut line = Line {
        name: input.name.clone(),
        kind: input.kind,
        counts: BTreeMap::new(),
        bad: Vec::new(),
        failure: None,
    };
    match result {
        Ok(found) => {
            line.counts = found.counts;
            line.bad = found.bad;
        }
        Err(error) => line.failure = Some(error),
    }
    line
}

fn summary(lines: &[Line]) -> String {
    let mut text = String::from(
        "| sample | kind | IMPROVED | same | untouched | MORE LOST | MORE ERRORS | WORSE | MISSED | NOT FIXED | HANGS | CRASHED | FAILED |\n|---|---|---|---|---|---|---|---|---|---|---|---|---|\n",
    );
    let order = [
        Verdict::Improved,
        Verdict::Same,
        Verdict::Untouched,
        Verdict::MoreLost,
        Verdict::MoreErrors,
        Verdict::Worse,
        Verdict::Missed,
        Verdict::NotFixed,
        Verdict::Hangs,
        Verdict::Crashed,
        Verdict::Failed,
    ];
    let mut totals: BTreeMap<Verdict, usize> = BTreeMap::new();
    for line in lines {
        let cells: Vec<String> = order
            .iter()
            .map(|verdict| line.counts.get(verdict).copied().unwrap_or(0).to_string())
            .collect();
        let _written = writeln!(text, "| {} | {} | {} |", line.name, line.kind.name(), cells.join(" | "));
        for (verdict, count) in &line.counts {
            *totals.entry(*verdict).or_insert(0) += count;
        }
    }
    let cells: Vec<String> = order
        .iter()
        .map(|verdict| totals.get(verdict).copied().unwrap_or(0).to_string())
        .collect();
    let _written = writeln!(text, "| **all** | | {} |", cells.join(" | "));
    for line in lines {
        if let Some(error) = &line.failure {
            let _written = writeln!(text, "\n{} did not run: {error}", line.name);
        } else if !line.bad.is_empty() {
            let _written = writeln!(text, "\n{} needs a look: {}", line.name, line.bad.join(", "));
        }
    }
    text
}
