use std::{
    error::Error,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    time::Duration,
};

use aldio::{
    FileSource, ReaderOptions,
    analyze::{Analysis, AnalyzeOptions, Places, analyze},
};
use serde_json::{Value, json};

use crate::{
    files::{self, Show},
    status::Status,
    stop,
};

/// Loudness follows ITU-R BS.1770 and EBU R 128. Whether a lossless file was made from a lossy one is only a guess from the end of its spectrum.
#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// Decibels of full scale below which sound counts as silence
    #[arg(long, default_value_t = AnalyzeOptions::default().silence_level, allow_negative_numbers = true)]
    silence_level: f32,
    /// Seconds that silence has to last
    #[arg(long, default_value_t = AnalyzeOptions::default().min_silence.as_secs_f32())]
    min_silence: f32,
    /// One JSON object for each file and line
    #[arg(long)]
    json: bool,
    /// Files to read at the same time, by default one for each core
    #[arg(long)]
    threads: Option<NonZeroUsize>,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let options = AnalyzeOptions {
        silence_level: args.silence_level,
        min_silence: Duration::try_from_secs_f32(args.min_silence)?,
        reader: ReaderOptions {
            control: stop::control(),
            ..ReaderOptions::default()
        },
    };
    files::for_each(&args.files, args.threads, args.json, |path| {
        Ok(Analyzed(analyze(FileSource::open(path)?, &options)?))
    })
}

struct Analyzed(Analysis);

fn decibels(value: f32) -> Option<f32> {
    (value > 0.0).then(|| 20.0 * value.log10())
}

fn places_to_json(places: &Places) -> Value {
    let listed: Vec<_> = places
        .listed
        .iter()
        .map(|place| [place.start.as_secs_f64(), place.end.as_secs_f64()])
        .collect();
    json!({ "count": places.count, "seconds": places.total.as_secs_f64(), "places": listed })
}

fn places_to_text(places: &Places) -> String {
    let Some(first) = places.listed.first() else {
        return "none".to_owned();
    };
    format!(
        "{} places, {:.3} s together, the first at {:.3} s",
        places.count,
        places.total.as_secs_f64(),
        first.start.as_secs_f64()
    )
}

impl Show for Analyzed {
    fn status(&self) -> Status {
        if self.0.problems.is_empty() {
            Status::Good
        } else {
            Status::Damaged
        }
    }

    fn to_json(&self, path: &Path) -> Value {
        let Analysis {
            loudness,
            clipping,
            silence,
            ..
        } = &self.0;
        json!({
            "path": path,
            "seconds": self.0.duration.as_secs_f64(),
            "integrated_lufs": loudness.integrated,
            "max_momentary_lufs": loudness.max_momentary,
            "max_short_term_lufs": loudness.max_short_term,
            "range_lu": loudness.range,
            "replay_gain_db": loudness.replay_gain(),
            "sample_peak_db": decibels(self.0.sample_peak),
            "true_peak_db": decibels(self.0.true_peak),
            "clipping": places_to_json(clipping),
            "silence": places_to_json(silence),
            "spectrum_end_hz": self.0.spectrum_end,
            "is_lossy_suspected": self.0.is_lossy_suspected,
            "problems": self.0.problems.count(),
        })
    }

    fn write_text(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        let Analysis {
            loudness,
            clipping,
            silence,
            ..
        } = &self.0;
        let number =
            |value: Option<f32>, unit: &str| value.map_or("-".to_owned(), |value| format!("{value:.1} {unit}"));
        writeln!(out, "{}", path.display())?;
        writeln!(
            out,
            "  loudness: {}, range {}, loudest {} (0.4 s) and {} (3 s)",
            number(loudness.integrated, "LUFS"),
            number(loudness.range, "LU"),
            number(loudness.max_momentary, "LUFS"),
            number(loudness.max_short_term, "LUFS")
        )?;
        writeln!(out, "  ReplayGain: {}", number(loudness.replay_gain(), "dB"))?;
        writeln!(
            out,
            "  peak: {} of the samples, {} between them",
            number(decibels(self.0.sample_peak), "dB"),
            number(decibels(self.0.true_peak), "dB")
        )?;
        writeln!(out, "  clipping: {}", places_to_text(clipping))?;
        writeln!(out, "  silence: {}", places_to_text(silence))?;
        match self.0.spectrum_end {
            Some(end) if self.0.is_lossy_suspected => writeln!(
                out,
                "  spectrum: ends at {end} Hz, probably made from a lossy file or a lower sample rate"
            )?,
            Some(end) => writeln!(out, "  spectrum: ends at {end} Hz")?,
            None => writeln!(out, "  spectrum: no sudden end")?,
        }
        for problem in self.0.problems.listed() {
            writeln!(out, "  damage: {problem}")?;
        }
        Ok(())
    }
}
