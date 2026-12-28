use std::{
    error::Error,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

use serde_json::json;
use vidia::{
    MappedFile,
    edit::{Precision, TrimOptions, split},
    encode::Quality,
};

use crate::{
    container::{container_of, tell_lost_tracks},
    shared::{ReplaceArgs, ThreadArgs, parse_time},
    subtitles::SubtitleArgs,
    watch::Watch,
};

const READ_SHARE: f64 = 0.3;

/// Divides a video at the key pictures nearest to the given times without encoding anything again, or with `--encode` at
/// these times
///
/// The extension chooses the container as for `vidia trim`.
#[derive(clap::Args)]
pub(crate) struct Args {
    input: PathBuf,
    /// The pieces are numbered: `scene.mp4` becomes `scene.1.mp4`, `scene.2.mp4` and so on
    #[arg(short, long)]
    output: PathBuf,
    /// Times to cut at, as in 10,1:30,2:05.5
    #[arg(long, required = true, value_parser = parse_time, value_delimiter = ',')]
    at: Vec<Duration>,
    /// Cut at the very times, by encoding the pictures up to the next key picture again; only H.264 and HEVC into MP4 and Matroska
    #[arg(long)]
    encode: bool,
    /// Of the pictures that are encoded, from 1 (smallest) to 100 (best), 75 unless said otherwise
    #[arg(long, requires = "encode")]
    quality: Option<Quality>,
    #[command(flatten)]
    texts: SubtitleArgs,
    #[command(flatten)]
    threads: ThreadArgs,
    #[command(flatten)]
    replace: ReplaceArgs,
    #[arg(long)]
    json: bool,
}

fn numbered(path: &Path, number: usize, count: usize) -> PathBuf {
    let width = count.to_string().len();
    let extension = path.extension().map(|extension| extension.to_string_lossy());
    let end = extension.map_or_else(String::new, |extension| format!(".{extension}"));
    path.with_extension(format!("{number:0width$}{end}"))
}

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn Error>> {
    let watch = Watch::start();
    let data = MappedFile::open(&args.input)?;
    let options = TrimOptions {
        control: watch.control.part(READ_SHARE),
        container: container_of(&args.output),
        subtitles: args.texts.find(&data, &watch)?,
        precision: if args.encode {
            Precision::Encoded
        } else {
            Precision::KeyPicture
        },
        threads: args.threads.get(),
        quality: args.quality,
        ..TrimOptions::default()
    };
    let pieces = split(&data, &args.at, &options)?;
    let existing = args.replace.existing();
    let share = (1.0 - READ_SHARE) / pieces.len().max(1) as f64;
    let mut written = Vec::new();
    for (index, piece) in pieces.iter().enumerate() {
        let output = numbered(&args.output, index + 1, pieces.len());
        piece.save(&output, existing, &watch.control.part(share))?;
        written.push(output);
    }
    let _quiet = watch.pause();
    if let Some(piece) = pieces.first() {
        tell_lost_tracks(piece.lost_tracks())?;
    }
    let mut out = io::stdout().lock();
    for (piece, output) in pieces.iter().zip(written) {
        let part = piece.parts().first().cloned().unwrap_or_default();
        let (start, end) = (part.start.as_secs_f64(), part.end.as_secs_f64());
        if args.json {
            writeln!(out, "{}", json!({ "output": output, "start": start, "end": end }))?;
        } else {
            writeln!(out, "{start:.3} - {end:.3} s: {}", output.display())?;
        }
    }
    Ok(ExitCode::SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_pieces_sort() {
        let name = |number, count| numbered(Path::new("a/b.c.mp4"), number, count);
        assert_eq!(name(2, 9), Path::new("a/b.c.2.mp4"));
        assert_eq!(name(2, 12), Path::new("a/b.c.02.mp4"));
        assert_eq!(numbered(Path::new("film"), 1, 1), Path::new("film.1"));
    }
}
