use std::{
    error::Error,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::Mutex,
};

use audia::fingerprint::{Fingerprint, Index, Match, Shared, Similar};
use serde_json::Value;

use crate::{
    compare::{compare_options, match_to_text, pair_to_json, relation_to_text},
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
    /// Files to read and to compare at the same time, by default one for each core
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
    let compared = files::for_each_numbered(&paths, args.threads, args.json, |number, _| {
        Ok(Pairs {
            similar: index.similar_behind(number, &options)?,
            number,
            index: &index,
            paths: &paths,
        })
    })?;
    Ok(status.and(compared))
}

/// A file with all those behind it that are similar.
struct Pairs<'a> {
    number: usize,
    similar: Vec<Similar>,
    index: &'a Index,
    paths: &'a [PathBuf],
}

impl Pairs<'_> {
    fn others(&self) -> impl Iterator<Item = (&Path, Shared, &[Match])> {
        let files = self.index.files();
        self.similar.iter().filter_map(move |similar| {
            let (first, second) = (files.get(self.number)?, files.get(similar.file)?);
            let shared = Shared::new(first, second, &similar.matches);
            Some((
                self.paths.get(similar.file)?.as_path(),
                shared,
                similar.matches.as_slice(),
            ))
        })
    }
}

impl Show for Pairs<'_> {
    fn status(&self) -> Status {
        Status::Good
    }

    fn to_json(&self, path: &Path) -> Value {
        self.others()
            .map(|(other, shared, matches)| pair_to_json(path, other, &shared, matches))
            .collect()
    }

    fn write_json(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        for (other, shared, matches) in self.others() {
            writeln!(out, "{}", pair_to_json(path, other, &shared, matches))?;
        }
        Ok(())
    }

    fn write_text(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        for (other, shared, matches) in self.others() {
            let relation = relation_to_text(&shared);
            writeln!(out, "{} and {}: {relation}", path.display(), other.display())?;
            for found in matches {
                writeln!(out, "  {}", match_to_text(found))?;
            }
        }
        Ok(())
    }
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
