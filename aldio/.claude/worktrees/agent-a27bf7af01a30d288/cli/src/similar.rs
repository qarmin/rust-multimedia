use std::{
    error::Error,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Mutex,
};

use aldio::fingerprint::{Fingerprint, Index};
use serde_json::{Value, json};

use crate::{
    compare::{compare_options, match_to_json, match_to_text},
    files::{self, Show},
    fingerprint::{of_file, options},
    status::Status,
    stop,
};

/// Prints every pair of files that share a part. Files that cannot be read are named and left out.
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Seconds from the start of each file that are used, by default all of the sound
    #[arg(long)]
    length: Option<u32>,
    /// One JSON object for each pair and line
    #[arg(long)]
    json: bool,
    /// Files to read at the same time, by default one for each core
    #[arg(long)]
    threads: Option<NonZeroUsize>,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let options = options(args.length);
    let found = Mutex::new(Vec::new());
    let status = files::for_each(&args.files, args.threads, args.json, |path| {
        let fingerprint = of_file(path, &options)?;
        if let Ok(mut found) = found.lock() {
            found.push((path.to_path_buf(), fingerprint));
        }
        Ok(Quiet)
    })?;
    let mut found: Vec<(PathBuf, Fingerprint)> = found.into_inner()?;
    found.sort_by(|a, b| a.0.cmp(&b.0));
    let (paths, fingerprints): (Vec<_>, Vec<_>) = found.into_iter().unzip();
    let index = Index::new(fingerprints, &stop::control())?;
    let options = compare_options();
    let mut out = io::stdout().lock();
    for (number, path) in paths.iter().enumerate() {
        for similar in index.similar_behind(number, &options)? {
            let Some(other) = paths.get(similar.file) else { continue };
            if args.json {
                let matches: Vec<_> = similar.matches.iter().map(match_to_json).collect();
                writeln!(out, "{}", json!({ "first": path, "second": other, "matches": matches }))?;
                continue;
            }
            writeln!(out, "{} and {}", path.display(), other.display())?;
            for found in &similar.matches {
                writeln!(out, "  {}", match_to_text(found))?;
            }
        }
    }
    Ok(status)
}

/// Only errors are shown while the files are read.
struct Quiet;

impl Show for Quiet {
    fn status(&self) -> Status {
        Status::Good
    }

    fn to_json(&self, _path: &Path) -> Value {
        Value::Null
    }

    fn write_text(&self, _out: &mut dyn Write, _path: &Path) -> io::Result<()> {
        Ok(())
    }
}
