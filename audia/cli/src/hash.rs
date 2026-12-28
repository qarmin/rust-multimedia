use std::{
    error::Error,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

use audia::{
    FileSource, ReaderOptions,
    hash::{self, Hashed},
};
use serde_json::{Value, json};

use crate::{
    files::{self, Show},
    status::Status,
    stop,
};

/// Both hashes ignore tags. That of the coded sound is fast and tells copies of the same file; that of the decoded sound is also the same for different lossless formats.
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Which hashes to compute
    #[arg(long, value_enum, default_value_t)]
    kind: Kind,
    /// One JSON object for each file and line
    #[arg(long)]
    json: bool,
    /// Files to read at the same time, by default one for each core
    #[arg(long)]
    threads: Option<NonZeroUsize>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, clap::ValueEnum)]
enum Kind {
    #[default]
    Both,
    Coded,
    Decoded,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let options = ReaderOptions {
        control: stop::control(),
        ..ReaderOptions::default()
    };
    files::for_each(&args.files, args.threads, args.json, |path| {
        let open = || FileSource::open(path);
        Ok(Hashes {
            coded: (args.kind != Kind::Decoded)
                .then(|| hash::coded(open()?, &options))
                .transpose()?,
            decoded: (args.kind != Kind::Coded)
                .then(|| hash::decoded(open()?, &options))
                .transpose()?,
        })
    })
}

struct Hashes {
    coded: Option<Hashed>,
    decoded: Option<Hashed>,
}

impl Hashes {
    fn is_damaged(&self) -> bool {
        let mut hashes = self.coded.iter().chain(&self.decoded);
        hashes.any(|hashed| hashed.problems.has_damage())
    }
}

impl Show for Hashes {
    fn status(&self) -> Status {
        if self.is_damaged() {
            Status::Damaged
        } else {
            Status::Good
        }
    }

    fn to_json(&self, path: &Path) -> Value {
        let hash = |hashed: &Option<Hashed>| hashed.as_ref().map(|hashed| hashed.hash.to_string());
        json!({
            "path": path,
            "coded": hash(&self.coded),
            "decoded": hash(&self.decoded),
            "damaged": self.is_damaged(),
        })
    }

    fn write_text(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        for hashed in self.coded.iter().chain(&self.decoded) {
            write!(out, "{}  ", hashed.hash)?;
        }
        let note = if self.is_damaged() { " (damaged)" } else { "" };
        writeln!(out, "{}{note}", path.display())
    }
}
