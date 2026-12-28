use std::{
    collections::BTreeMap,
    error::Error,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::{Mutex, PoisonError},
};

use serde_json::{Value, json};
use vidia::{
    ContainerFormat, MappedFile, Stage, Unit,
    check::{CheckOptions, Depth, Problem, Report, Verdict, check},
};

use crate::{shared::ThreadArgs, watch::Watch, with_causes};

const EXIT_DAMAGED: u8 = 1;
const EXIT_FAILED: u8 = 2;
const EXIT_UNSUPPORTED: u8 = 3;

/// Exit code: 0 when every file is intact, 1 when one is damaged, 2 when one cannot be read, 3 when one is unsupported;
/// the lowest of them wins over the others
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// One JSON object for each file and line
    #[arg(long)]
    json: bool,
    /// Read only the container, without decoding any frame
    #[arg(long)]
    structure: bool,
    /// Stop at the first problem of a file
    #[arg(long)]
    stop_early: bool,
    /// How many problems of a file to list
    #[arg(long, default_value_t = 20)]
    max_problems: usize,
    #[command(flatten)]
    threads: ThreadArgs,
}

/// Results of files that are checked side by side, written in the order of the files.
struct Results<'a> {
    files: &'a [PathBuf],
    is_json: bool,
    /// Those of files whose turn has not come yet.
    waiting: BTreeMap<usize, Checked>,
    written: usize,
    status: Option<u8>,
    failure: Option<io::Error>,
}

type Checked = vidia::Result<Report>;

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    let watch = Watch::start();
    let threads = args.threads.get();
    let count = args.files.len();
    let results = Mutex::new(Results {
        files: &args.files,
        is_json: args.json,
        waiting: BTreeMap::new(),
        written: 0,
        status: None,
        failure: None,
    });
    let meter = watch.control.stage(Stage::Files, Unit::Files, count as u64, 0.0);
    threads.run(args.files.iter().enumerate(), |(index, path)| {
        if watch.control.is_cancelled() {
            return;
        }
        let options = CheckOptions {
            depth: if args.structure { Depth::Structure } else { Depth::Full },
            max_problems: args.max_problems,
            stop_early: args.stop_early,
            threads: threads.clone(),
            // the only video shows its own progress
            control: if count == 1 {
                watch.control.clone()
            } else {
                watch.control.item(1.0 / count as f64)
            },
            ..CheckOptions::default()
        };
        let result = MappedFile::open(path).and_then(|data| check(&data, &options));
        meter.add(1);
        if !watch.control.is_cancelled() {
            let _quiet = watch.pause();
            let mut results = results.lock().unwrap_or_else(PoisonError::into_inner);
            results.add(index, result);
        }
    });
    watch.control.check()?;
    let results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    match results.failure {
        Some(error) => Err(error.into()),
        None => Ok(results.status.map_or(ExitCode::SUCCESS, ExitCode::from)),
    }
}

impl Results<'_> {
    fn add(&mut self, index: usize, result: Checked) {
        let code = match &result {
            Ok(report) => match report.verdict {
                Verdict::Intact => None,
                Verdict::Damaged => Some(EXIT_DAMAGED),
                Verdict::Unsupported => Some(EXIT_UNSUPPORTED),
            },
            Err(_) => Some(EXIT_FAILED),
        };
        self.status = [self.status, code].into_iter().flatten().min();
        self.waiting.insert(index, result);
        while let Some(result) = self.waiting.remove(&self.written)
            && let Some(path) = self.files.get(self.written)
        {
            self.written += 1;
            if let Err(error) = self.write(path, &result) {
                self.failure.get_or_insert(error);
            }
        }
    }

    fn write(&self, path: &Path, result: &Checked) -> io::Result<()> {
        let mut out = io::stdout().lock();
        match result {
            Ok(report) if self.is_json => writeln!(out, "{}", to_json(path, report)),
            Ok(report) => write_text(&mut out, path, report),
            Err(error) if self.is_json => writeln!(out, "{}", json!({ "path": path, "error": with_causes(error) })),
            Err(error) => writeln!(out, "{}: {}", path.display(), with_causes(error)),
        }
    }
}

fn to_json(path: &Path, report: &Report) -> Value {
    let problems: Vec<_> = report.problems.iter().map(problem_to_json).collect();
    json!({
        "path": path,
        "verdict": report.verdict.to_string(),
        "container": report.format.map(ContainerFormat::short_name),
        "packets": report.packets,
        "frames": report.frames,
        "problem_count": report.problem_count,
        "problems": problems,
        "unsupported": report.unsupported,
        "unverified": report.unverified,
    })
}

fn problem_to_json(problem: &Problem) -> Value {
    json!({
        "kind": problem.kind.to_string(),
        "offset": problem.offset,
        "time": problem.time.map(|time| time.as_secs_f64()),
        "track": problem.track,
        "message": problem.message,
    })
}

fn write_text(out: &mut impl Write, path: &Path, report: &Report) -> io::Result<()> {
    writeln!(out, "{}: {}", path.display(), report.verdict)?;
    for problem in &report.problems {
        let time = problem
            .time
            .map(|time| format!(" (at {:.3} s)", time.as_secs_f64()))
            .unwrap_or_default();
        writeln!(out, "  {}: {}{time}", problem.kind, problem.message)?;
    }
    let hidden = report.problem_count - report.problems.len() as u64;
    if hidden > 0 {
        writeln!(out, "  and {hidden} more problems")?;
    }
    for reason in &report.unsupported {
        writeln!(out, "  not checked: {reason}")?;
    }
    Ok(())
}
