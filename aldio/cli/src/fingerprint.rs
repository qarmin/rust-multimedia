use std::{
    error::Error,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    time::Duration,
};

use aldio::{
    FileSource, ReaderOptions,
    fingerprint::{Fingerprint, FingerprintOptions, fingerprint},
};
use serde_json::{Value, json};

use crate::{
    files::{self, Show},
    status::Status,
    stop,
};

/// The fingerprint is that of Chromaprint, which `fpcalc` prints and AcoustID knows.
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Seconds from the start that are used, by default all of the sound
    #[arg(long)]
    length: Option<u32>,
    /// Numbers instead of the short text
    #[arg(long)]
    raw: bool,
    /// One JSON object for each file and line
    #[arg(long)]
    json: bool,
    /// Files to read at the same time, by default one for each core
    #[arg(long)]
    threads: Option<NonZeroUsize>,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let options = options(args.length);
    files::for_each(&args.files, args.threads, args.json, |path| {
        Ok(Printed {
            fingerprint: of_file(path, &options)?,
            is_raw: args.raw,
        })
    })
}

pub(crate) fn options(length: Option<u32>) -> FingerprintOptions {
    FingerprintOptions {
        max_duration: length.map(|seconds| Duration::from_secs(seconds.into())),
        reader: ReaderOptions {
            control: stop::control(),
            ..ReaderOptions::default()
        },
    }
}

pub(crate) fn of_file(path: &Path, options: &FingerprintOptions) -> aldio::Result<Fingerprint> {
    fingerprint(FileSource::open(path)?, options)
}

struct Printed {
    fingerprint: Fingerprint,
    is_raw: bool,
}

impl Show for Printed {
    fn status(&self) -> Status {
        Status::Good
    }

    fn to_json(&self, path: &Path) -> Value {
        let fingerprint = if self.is_raw {
            json!(self.fingerprint.words)
        } else {
            json!(self.fingerprint.to_text())
        };
        json!({ "path": path, "fingerprint": fingerprint })
    }

    fn write_text(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        if self.is_raw {
            let words: Vec<_> = self.fingerprint.words.iter().map(u32::to_string).collect();
            writeln!(out, "{}: {}", path.display(), words.join(","))
        } else {
            writeln!(out, "{}: {}", path.display(), self.fingerprint.to_text())
        }
    }
}
