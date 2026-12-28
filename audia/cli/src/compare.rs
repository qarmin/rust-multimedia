use std::{
    error::Error,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
};

use audia::fingerprint::{CompareOptions, Match, Relation, RelationLimits, Shared, compare};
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
    let shared = Shared::new(&first, &second, &matches);
    let mut out = io::stdout().lock();
    if args.json {
        writeln!(out, "{}", pair_to_json(&args.first, &args.second, &shared, &matches))?;
    } else {
        writeln!(out, "{}", relation_to_text(&shared))?;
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

pub(crate) fn relation_to_text(shared: &Shared) -> &'static str {
    match shared.relation(&RelationLimits::default()) {
        Relation::Same => "the same sound",
        Relation::FirstContainsSecond => "the first contains the second",
        Relation::SecondContainsFirst => "the second contains the first",
        Relation::Overlap => "a part in common",
        Relation::Different => "nothing in common",
    }
}

const fn relation_name(relation: Relation) -> &'static str {
    match relation {
        Relation::Same => "same",
        Relation::FirstContainsSecond => "first_contains_second",
        Relation::SecondContainsFirst => "second_contains_first",
        Relation::Overlap => "overlap",
        Relation::Different => "different",
    }
}

pub(crate) fn pair_to_json(first: &Path, second: &Path, shared: &Shared, matches: &[Match]) -> Value {
    json!({
        "first": first,
        "second": second,
        "relation": relation_name(shared.relation(&RelationLimits::default())),
        "shared": [shared.first, shared.second],
        "matches": matches.iter().map(match_to_json).collect::<Vec<_>>(),
    })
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

fn match_to_json(found: &Match) -> Value {
    let range = |range: &std::ops::Range<Duration>| [range.start.as_secs_f64(), range.end.as_secs_f64()];
    json!({
        "first": range(&found.first),
        "second": range(&found.second),
        "similarity": found.similarity,
    })
}
