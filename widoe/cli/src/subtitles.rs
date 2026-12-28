use std::{
    error, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    sync::Arc,
};

use widoe::{
    Error, Existing, Limits, MappedFile, NewFile,
    captions::{CaptionOptions, captions},
    edit::{Subtitle, SubtitleOptions, SubtitleTrack, from_srt, subtitle_tracks, subtitles, to_srt, to_vtt},
};

use crate::{shared::ReplaceArgs, watch::Watch};

#[derive(clap::Args)]
pub(crate) struct Args {
    input: PathBuf,
    /// File for the subtitles, SRT unless it ends with .vtt; by default they are printed
    #[arg(short, long)]
    output: Option<PathBuf>,
    /// Number of the track, as `widoe probe` lists them, by default the first one with text
    #[arg(long)]
    track: Option<u32>,
    /// Only list the tracks: number, language and name
    #[arg(long, conflicts_with_all = ["output", "track"])]
    list: bool,
    #[command(flatten)]
    replace: ReplaceArgs,
}

pub(crate) fn run(args: &Args) -> Result<ExitCode, Box<dyn error::Error>> {
    let watch = Watch::start();
    let file = MappedFile::open(&args.input)?;
    if args.list {
        let tracks = subtitle_tracks(&file, Limits::default(), watch.control.flag())?;
        let _quiet = watch.pause();
        let mut out = io::stdout().lock();
        for SubtitleTrack { id, language, name } in tracks {
            writeln!(out, "{id} {} {name}", language.as_deref().unwrap_or("und"))?;
        }
        return Ok(ExitCode::SUCCESS);
    }
    let options = SubtitleOptions {
        track: args.track,
        control: watch.control.clone(),
        ..SubtitleOptions::default()
    };
    let found = subtitles(&file, &options)?;
    let _quiet = watch.pause();
    write_subtitles(&found, args.output.as_deref(), args.replace.existing())?;
    Ok(ExitCode::SUCCESS)
}

/// UTF-16 has to begin with its mark, as programs on Windows write it.
fn decoded(bytes: &[u8]) -> Option<String> {
    let wide = |bytes: &[u8], unit: fn([u8; 2]) -> u16| {
        let units: Vec<_> = bytes.as_chunks::<2>().0.iter().map(|&bytes| unit(bytes)).collect();
        String::from_utf16(&units).ok()
    };
    match bytes {
        [0xFF, 0xFE, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xFE, 0xFF, rest @ ..] => wide(rest, u16::from_be_bytes),
        _ => std::str::from_utf8(bytes).ok().map(str::to_owned),
    }
}

/// Prints them unless there is a file for them.
pub(crate) fn write_subtitles(
    subtitles: &[Subtitle],
    output: Option<&Path>,
    existing: Existing,
) -> Result<(), Box<dyn error::Error>> {
    let is_web = output
        .and_then(Path::extension)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("vtt"));
    let text = if is_web { to_vtt(subtitles) } else { to_srt(subtitles) };
    if let Some(output) = output {
        let mut new = NewFile::create(output, existing)?;
        new.write_all(text.as_bytes()).map_err(|source| new.error(source))?;
        new.commit()?;
    } else {
        io::stdout().lock().write_all(text.as_bytes())?;
    }
    Ok(())
}

/// Subtitles that the old file does not have as a track.
#[derive(clap::Args)]
pub(crate) struct SubtitleArgs {
    /// SRT or VTT file for a new track of subtitles, with the times of the old video; only when an MP4 or Matroska file is
    /// made from one of another container
    #[arg(long, value_name = "FILE")]
    subtitles: Option<PathBuf>,
    /// Make such a track from the closed captions of television in the video
    #[arg(long, conflicts_with = "subtitles")]
    captions: bool,
}

impl SubtitleArgs {
    /// The option that was given.
    pub(crate) fn given(&self) -> Option<&'static str> {
        let captions = self.captions.then_some("--captions");
        self.subtitles.as_ref().map(|_| "--subtitles").or(captions)
    }

    pub(crate) fn find(&self, data: &[u8], watch: &Watch) -> widoe::Result<Vec<Subtitle>> {
        let found = if let Some(path) = &self.subtitles {
            let bytes = fs::read(path).map_err(|source| Error::Read {
                path: path.clone(),
                source: Arc::new(source),
            })?;
            let text = decoded(&bytes);
            from_srt(&text.ok_or_else(|| Error::Unsupported("subtitles that are neither UTF-8 nor UTF-16".to_owned()))?)
        } else if self.captions {
            let options = CaptionOptions {
                control: watch.control.flag().clone().into(),
                ..CaptionOptions::default()
            };
            captions(data, &options)?
        } else {
            return Ok(Vec::new());
        };
        if found.is_empty() {
            return Err(Error::Unsupported("subtitles without any text".to_owned()));
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_of_windows_are_read() {
        assert_eq!(decoded(b"\xFF\xFE\x05\x01a\0").as_deref(), Some("ąa"));
        assert_eq!(decoded(b"\xFE\xFF\x01\x05\0a").as_deref(), Some("ąa"));
        assert_eq!(decoded("ąa".as_bytes()).as_deref(), Some("ąa"));
        assert_eq!(decoded(b"\xB9a"), None);
    }
}
