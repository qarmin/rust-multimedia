use std::{
    error::Error,
    io::{self, Write},
    path::PathBuf,
    process::ExitCode,
};

use clap::ValueEnum;
use serde_json::json;
use widoe::{
    MappedFile,
    edit::{Precision, TrimOptions, trim},
    encode::Quality,
};

use crate::{
    container::{container_of, tell_lost_tracks},
    cropping::{Cropping, as_text, parse_cropping},
    shared::{ReplaceArgs, SelectionArgs, ThreadArgs},
    subtitles::SubtitleArgs,
    watch::Watch,
};

const READ_SHARE: f64 = 0.3;
const SEARCH_SHARE: f64 = 0.2;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum Start {
    /// At the last key picture before the wanted time
    Before,
    /// At the key picture nearest to it
    Nearest,
    /// At the very time, by hiding what lies before it; only into MP4 and MOV
    Exact,
    /// At the very time, by encoding the pictures up to the next key picture again; only H.264 and HEVC into MP4 and Matroska
    Encode,
}

/// Copies parts of a video into a new file without encoding anything again, unless `--start encode` allows it at the cuts
///
/// With another extension than before the new file is an MP4 or Matroska one, with the video, all sound, chapters
/// and subtitles that are only text.
#[derive(clap::Args)]
pub(crate) struct Args {
    input: PathBuf,
    #[arg(short, long)]
    output: PathBuf,
    #[command(flatten)]
    selection: SelectionArgs,
    #[command(flatten)]
    texts: SubtitleArgs,
    /// Where parts begin
    #[arg(long, value_enum, default_value_t = Start::Before)]
    start: Start,
    /// Of the pictures that `--start encode` encodes, from 1 (smallest) to 100 (best), 75 unless said otherwise
    #[arg(long)]
    quality: Option<Quality>,
    /// Show only WIDTHxHEIGHT+LEFT+TOP of the pictures, or what lies inside of `black` or `still` borders, by the settings
    /// of the video: nothing is encoded, the rest stays hidden in the file. Only H.264 and HEVC into MP4 and Matroska
    #[arg(long, value_parser = parse_cropping)]
    crop: Option<Cropping>,
    #[command(flatten)]
    threads: ThreadArgs,
    #[command(flatten)]
    replace: ReplaceArgs,
    #[arg(long)]
    json: bool,
}

impl Args {
    fn options(&self, data: &[u8], watch: &Watch) -> widoe::Result<TrimOptions> {
        let threads = self.threads.get();
        let find = |crop: Cropping| crop.find(data, threads.clone(), &watch.control.part(SEARCH_SHARE));
        Ok(TrimOptions {
            parts: self.selection.parts(),
            dropped_tracks: self.selection.dropped_tracks(data)?,
            container: container_of(&self.output),
            subtitles: self.texts.find(data, watch)?,
            crop: self.crop.map(find).transpose()?.flatten(),
            precision: match self.start {
                Start::Before => Precision::KeyPicture,
                Start::Nearest => Precision::Nearest,
                Start::Exact => Precision::Exact,
                Start::Encode => Precision::Encoded,
            },
            control: watch.control.part(READ_SHARE),
            threads,
            quality: self.quality,
            ..TrimOptions::default()
        })
    }
}

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    if args.quality.is_some() && !matches!(args.start, Start::Encode) {
        return Err("--quality is only for --start encode".into());
    }
    let watch = Watch::start();
    let data = MappedFile::open(&args.input)?;
    let trimmed = trim(&data, &args.options(&data, &watch)?)?;
    let searched = if args.crop.is_some() { SEARCH_SHARE } else { 0.0 };
    trimmed.save(
        &args.output,
        args.replace.existing(),
        &watch.control.part(1.0 - READ_SHARE - searched),
    )?;
    let _quiet = watch.pause();
    tell_lost_tracks(trimmed.lost_tracks())?;
    let parts = trimmed.parts();
    let encoded = trimmed.encoded_pictures();
    let mut out = io::stdout().lock();
    if args.json {
        let parts: Vec<_> = parts
            .iter()
            .map(|part| [part.start.as_secs_f64(), part.end.as_secs_f64()])
            .collect();
        writeln!(
            out,
            "{}",
            json!({ "output": args.output, "parts": parts, "duration": trimmed.duration().as_secs_f64(), "encoded_pictures": encoded, "crop": trimmed.crop().map(as_text) })
        )?;
    } else {
        for part in parts {
            writeln!(
                out,
                "kept {:.3} - {:.3} s",
                part.start.as_secs_f64(),
                part.end.as_secs_f64()
            )?;
        }
        if let Some(crop) = trimmed.crop() {
            writeln!(out, "shows {}", as_text(crop))?;
        }
        if encoded > 0 {
            writeln!(out, "encoded {encoded} pictures again")?;
        }
    }
    Ok(ExitCode::SUCCESS)
}
