//! Compares pairs of files by our fingerprints with several limits and by those of rusty-chromaprint with `preset_test1`, as czkawka uses it.
//!
//! Reads lines `kind<TAB>first<TAB>second` from the standard input and writes a line of JSON for each. `just similar` makes the pairs and reads the result.

use std::{
    collections::BTreeMap,
    error::Error,
    io::{self, BufRead},
    process::ExitCode,
    sync::Mutex,
    thread,
    time::Duration,
};

use audia::{
    AudioReader, FileSource, ReaderOptions,
    fingerprint::{
        CompareOptions, Fingerprint, FingerprintOptions, Match, RelationLimits, Shared, compare, fingerprint,
    },
};
use rusty_chromaprint::{Configuration, Fingerprinter, match_fingerprints};
use serde_json::{Value, json};

const THREADS: usize = 5;
const LIMITS: [f32; 9] = [2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.5, 11.0];
const SHORTEST_PART: Duration = Duration::from_secs(5);

type Failure = Box<dyn Error + Send + Sync>;

struct Both {
    ours: Fingerprint,
    theirs: Vec<u32>,
}

fn read(path: &str, configuration: &Configuration) -> Result<Both, Failure> {
    let ours = fingerprint(FileSource::open(path)?, &FingerprintOptions::default())?;
    let mut reader = AudioReader::new(FileSource::open(path)?, &ReaderOptions::default())?.into_samples::<i16>();
    let track = reader.track();
    let mut printer = Fingerprinter::new(configuration);
    printer
        .start(track.sample_rate, track.channels.count().into())
        .map_err(|error| error.to_string())?;
    while let Some(block) = reader.next_block()? {
        printer.consume(block.samples);
    }
    printer.finish();
    Ok(Both {
        ours,
        theirs: printer.fingerprint().to_vec(),
    })
}

fn shown(found: &Match) -> Value {
    json!([
        found.first.start.as_secs_f64(),
        found.second.start.as_secs_f64(),
        found.duration().as_secs_f64(),
        found.difference
    ])
}

fn compared(first: &Both, second: &Both, configuration: &Configuration) -> Result<Value, Failure> {
    let ours = LIMITS
        .iter()
        .map(|&max_difference| {
            let options = CompareOptions {
                min_duration: SHORTEST_PART,
                max_difference,
                ..CompareOptions::default()
            };
            let matches = compare(&first.ours, &second.ours, &options)?;
            let shared = Shared::new(&first.ours, &second.ours, &matches);
            Ok(json!({ "limit": max_difference, "shared": [shared.first, shared.second], "parts": matches.iter().map(shown).collect::<Vec<_>>() }))
        })
        .collect::<Result<Vec<_>, Failure>>()?;
    let segments =
        match_fingerprints(&first.theirs, &second.theirs, configuration).map_err(|error| error.to_string())?;
    let theirs: Vec<_> = segments
        .iter()
        .map(|segment| {
            json!([
                segment.start1(configuration),
                segment.start2(configuration),
                segment.duration(configuration),
                segment.score
            ])
        })
        .collect();
    let matches = compare(&first.ours, &second.ours, &CompareOptions::default())?;
    let relation = Shared::new(&first.ours, &second.ours, &matches).relation(&RelationLimits::default());
    Ok(json!({
        "relation": format!("{relation:?}"),
        "seconds": [first.ours.duration().as_secs_f64(), second.ours.duration().as_secs_f64()],
        "ours": ours,
        "theirs": theirs,
    }))
}

fn run() -> Result<(), Failure> {
    let lines = io::stdin().lock().lines().collect::<Result<Vec<_>, _>>()?;
    let pairs: Vec<(&str, &str, &str)> = lines
        .iter()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            Some((parts.next()?, parts.next()?, parts.next()?))
        })
        .collect();
    let configuration = Configuration::preset_test1();
    let mut paths: Vec<&str> = pairs.iter().flat_map(|&(_, first, second)| [first, second]).collect();
    paths.sort_unstable();
    paths.dedup();
    let files = Mutex::new(BTreeMap::new());
    let next = Mutex::new(paths.into_iter());
    let take = || next.lock().ok()?.next();
    thread::scope(|scope| {
        let work = || {
            while let Some(path) = take() {
                match read(path, &configuration) {
                    Ok(both) => {
                        if let Ok(mut files) = files.lock() {
                            files.insert(path, both);
                        }
                    }
                    Err(error) => eprintln!("{path}: {error}"),
                }
            }
        };
        for _ in 0..THREADS {
            scope.spawn(work);
        }
    });
    let files = files.into_inner().unwrap_or_else(|poisoned| poisoned.into_inner());
    for (kind, first, second) in pairs {
        let (Some(a), Some(b)) = (files.get(first), files.get(second)) else {
            return Err(format!("{first} or {second} cannot be read").into());
        };
        let mut result = compared(a, b, &configuration)?;
        result["kind"] = json!(kind);
        result["files"] = json!([first, second]);
        println!("{result}");
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::FAILURE
        }
    }
}
