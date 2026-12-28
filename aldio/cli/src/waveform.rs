use std::{
    error::Error,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

use aldio::{
    FileSource, ReaderOptions,
    analyze::{WaveLevel, Waveform, WaveformOptions, waveform},
    samples::MixDown,
};
use serde_json::{Value, json};

use crate::{
    files::{self, Show},
    status::Status,
    stop,
};

/// The smallest, the largest and the RMS value of parts of equal length, 1 for full scale. As text one line for each part, with the values of every channel.
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// How many parts the sound is divided into
    #[arg(long, default_value_t = WaveformOptions::default().parts)]
    parts: usize,
    /// Mix all channels into one
    #[arg(long)]
    mono: bool,
    /// One JSON object for each file and line
    #[arg(long)]
    json: bool,
    /// Files to read at the same time, by default one for each core
    #[arg(long)]
    threads: Option<NonZeroUsize>,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let options = WaveformOptions {
        reader: ReaderOptions {
            control: stop::control(),
            mix: args.mono.then_some(MixDown::Mono),
            ..ReaderOptions::default()
        },
        parts: args.parts,
    };
    files::for_each(&args.files, args.threads, args.json, |path| {
        Ok(Wave(waveform(FileSource::open(path)?, &options)?))
    })
}

struct Wave(Waveform);

impl Show for Wave {
    fn status(&self) -> Status {
        if self.0.problems.has_damage() {
            Status::Damaged
        } else {
            Status::Good
        }
    }

    fn to_json(&self, path: &Path) -> Value {
        let list = |levels: &[WaveLevel], value: fn(&WaveLevel) -> f32| levels.iter().map(value).collect::<Vec<_>>();
        let channels = self.0.channels.iter().map(|levels| {
            json!({
                "min": list(levels, |level| level.min),
                "max": list(levels, |level| level.max),
                "rms": list(levels, |level| level.rms),
            })
        });
        json!({
            "path": path,
            "sample_rate": self.0.spec.sample_rate,
            "samples": self.0.samples,
            "duration": self.0.spec.time_of(self.0.samples).as_secs_f64(),
            "channels": channels.collect::<Vec<_>>(),
            "damaged": self.0.problems.has_damage(),
        })
    }

    fn write_text(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        writeln!(out, "{}", path.display())?;
        let parts = self.0.channels.first().map_or(0, Vec::len);
        for part in 0..parts {
            for level in self.0.channels.iter().filter_map(|levels| levels.get(part)) {
                write!(out, "  {:9.6} {:9.6} {:8.6}", level.min, level.max, level.rms)?;
            }
            writeln!(out)?;
        }
        Ok(())
    }
}
