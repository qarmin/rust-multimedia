use std::{
    error::Error,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

use audia::{
    FileSource, Problem,
    check::{CheckOptions, Depth, Report, Verdict, check},
};
use serde_json::{Value, json};

use crate::{
    files::{self, Show},
    status::Status,
    stop,
};

#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// One JSON object for each file and line
    #[arg(long)]
    json: bool,
    /// Read the structure without decoding the sound
    #[arg(long)]
    structure: bool,
    /// Stop at the first damage of a file
    #[arg(long)]
    first: bool,
    /// How many problems of a file to list
    #[arg(long, default_value_t = 20)]
    max_problems: usize,
    /// Files to check at the same time, by default one for each core
    #[arg(long)]
    threads: Option<NonZeroUsize>,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let options = CheckOptions {
        depth: if args.structure { Depth::Structure } else { Depth::Full },
        max_problems: args.max_problems,
        stop_early: args.first,
        control: stop::control(),
    };
    files::for_each(&args.files, args.threads, args.json, |path| {
        check(FileSource::open(path)?, &options)
    })
}

impl Show for Report {
    fn status(&self) -> Status {
        match self.verdict {
            Verdict::Intact => Status::Good,
            Verdict::Damaged => Status::Damaged,
            Verdict::Unsupported => Status::Unsupported,
        }
    }

    fn to_json(&self, path: &Path) -> Value {
        json!({
            "path": path,
            "verdict": self.verdict.to_string(),
            "container": self.format.map(|format| format.to_string()),
            "problem_count": self.problems.count(),
            "problems": self.problems.listed().iter().map(problem_to_json).collect::<Vec<_>>(),
            "unsupported": self.unsupported,
        })
    }

    fn write_text(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        writeln!(out, "{}: {}", path.display(), self.verdict)?;
        for problem in self.problems.listed() {
            writeln!(out, "  {problem}")?;
        }
        let hidden = self.problems.count() - self.problems.listed().len() as u64;
        if hidden > 0 {
            writeln!(out, "  and {hidden} more problems")?;
        }
        for reason in &self.unsupported {
            writeln!(out, "  not checked: {reason}")?;
        }
        Ok(())
    }
}

pub(crate) fn problem_to_json(problem: &Problem) -> Value {
    json!({
        "kind": problem.kind.to_string(),
        "message": problem.message,
        "offset": problem.offset,
        "time": problem.time.map(|time| time.as_secs_f64()),
        "track": problem.track,
    })
}
