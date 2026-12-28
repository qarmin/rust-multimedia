use std::{
    error::Error,
    io::{self, Write},
    path::PathBuf,
    time::Duration,
};

use aldio::fingerprint::{CompareOptions, Match, compare};
use serde_json::{Value, json};

use crate::{
    fingerprint::{of_file, options},
    status::Status,
    stop,
};

#[derive(clap::Args)]
pub(crate) struct Args {
    first: PathBuf,
    second: PathBuf,
    /// One JSON object
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let options = options(None);
    let first = of_file(&args.first, &options)?;
    let second = of_file(&args.second, &options)?;
    let matches = compare(&first, &second, &compare_options())?;
    let mut out = io::stdout().lock();
    if args.json {
        let matches: Vec<_> = matches.iter().map(match_to_json).collect();
        writeln!(
            out,
            "{}",
            json!({ "first": args.first, "second": args.second, "matches": matches })
        )?;
    } else if matches.is_empty() {
        writeln!(out, "nothing in common")?;
    } else {
        for found in &matches {
            writeln!(out, "{}", match_to_text(found))?;
        }
    }
    Ok(Status::Good)
}

pub(crate) fn compare_options() -> CompareOptions {
    CompareOptions {
        control: stop::control(),
        ..CompareOptions::default()
    }
}

pub(crate) fn match_to_text(found: &Match) -> String {
    let time = |time: Duration| format!("{:.1} s", time.as_secs_f64());
    format!(
        "{} to {} is at {} to {}, {:.0}% the same",
        time(found.first.start),
        time(found.first.end),
        time(found.second.start),
        time(found.second.end),
        found.similarity * 100.0
    )
}

pub(crate) fn match_to_json(found: &Match) -> Value {
    let range = |range: &std::ops::Range<Duration>| [range.start.as_secs_f64(), range.end.as_secs_f64()];
    json!({
        "first": range(&found.first),
        "second": range(&found.second),
        "similarity": found.similarity,
    })
}
