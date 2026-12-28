use std::{
    error::Error,
    io::{self, Write},
    path::{Path, PathBuf},
};

use aldio::{FileSource, Info, media::Track};
use serde_json::{Value, json};

use crate::{
    status::{self, Status},
    stop,
};

#[derive(clap::Args)]
pub(crate) struct Args {
    #[arg(required = true)]
    files: Vec<PathBuf>,
    /// One JSON object for each file and line
    #[arg(long)]
    json: bool,
}

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let mut out = io::stdout().lock();
    let mut status = Status::Good;
    let control = stop::control();
    for path in &args.files {
        stop::check()?;
        let info = FileSource::open(path).and_then(|source| aldio::probe(source, &control));
        if let Err(error) = &info {
            status = status.and(status::of_error(error));
        }
        match info {
            Ok(info) if args.json => writeln!(out, "{}", to_json(path, &info))?,
            Ok(info) => write_text(&mut out, path, &info)?,
            Err(error) if args.json => {
                writeln!(out, "{}", json!({ "path": path, "error": status::describe(&error) }))?;
            }
            Err(error) => writeln!(out, "{}: {}", path.display(), status::describe(&error))?,
        }
    }
    Ok(status)
}

fn to_json(path: &Path, info: &Info) -> Value {
    json!({
        "path": path,
        "container": info.format.to_string(),
        "size": info.size,
        "tracks": info.tracks.iter().map(track_to_json).collect::<Vec<_>>(),
    })
}

fn track_to_json(track: &Track) -> Value {
    json!({
        "id": track.id,
        "codec": track.codec.to_string(),
        "sample_rate": track.sample_rate,
        "channels": track.channels.count(),
        "layout": track.channels.to_string(),
        "format": track.sample_format.to_string(),
        "language": track.label.language,
        "title": track.label.title,
        "default": track.label.is_default,
        "samples": track.samples,
        "duration": track.duration().map(|duration| duration.as_secs_f64()),
        "bit_rate": track.bit_rate(),
    })
}

fn write_text(out: &mut impl Write, path: &Path, info: &Info) -> io::Result<()> {
    writeln!(out, "{}: {}, {} bytes", path.display(), info.format, info.size)?;
    for track in &info.tracks {
        write!(out, "  track {}: {}, {}", track.id, track.codec, track.spec())?;
        if let Some(duration) = track.duration() {
            write!(out, ", {:.3} s", duration.as_secs_f64())?;
        }
        if let Some(kilobits) = track.kilobits() {
            write!(out, ", {kilobits} kb/s")?;
        }
        if let Some(language) = &track.label.language {
            write!(out, ", {language}")?;
        }
        if let Some(title) = &track.label.title {
            write!(out, ", {title:?}")?;
        }
        if info.tracks.len() > 1 && track.label.is_default == Some(true) {
            write!(out, ", default")?;
        }
        writeln!(out)?;
    }
    Ok(())
}
