use std::{
    error::Error,
    fs,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
};

use aldio::{
    FileSource,
    cut::{CutSong, add_performers, cut_song, songs},
    tags::{self, TagKey, TagOptions},
};
use serde_json::{Value, json};

use crate::{
    files::{self, Show},
    status::Status,
    stop,
    tags::{is_cue_sheet, read_chapters},
};

/// Packets are copied and never encoded again. Songs begin where the chapters of the file do, or those of a cue sheet, and together they have all of the sound. The new files keep the tags of the old one and get the title and number of their song, and its artist when a cue sheet tells one.
#[derive(clap::Args)]
pub(crate) struct Args {
    file: PathBuf,
    /// Directory for the songs, made when it is missing; files are never overwritten
    #[arg(long, short)]
    output: PathBuf,
    /// Cue sheet (`.cue`) or file of text with a time such as `1:02:03.5` and a title in each line, instead of the chapters of the file
    #[arg(long, value_name = "FILE")]
    chapters: Option<PathBuf>,
    /// Track to copy, the first one by default
    #[arg(long)]
    track: Option<u32>,
    /// Songs that are written at the same time, by default one for each core
    #[arg(long)]
    threads: Option<NonZeroUsize>,
    /// One JSON object for each song and line
    #[arg(long)]
    json: bool,
}

/// Field of the tags of an album with the text of a cue sheet.
const CUE_SHEET: &str = "CUESHEET";

pub(crate) fn run(args: &Args) -> Result<Status, Box<dyn Error>> {
    let control = stop::control();
    let (chapters, sheet) = if let Some(path) = &args.chapters {
        let sheet = if is_cue_sheet(path) {
            fs::read(path).map_err(|error| format!("cannot read {path:?}: {error}"))?
        } else {
            Vec::new()
        };
        (read_chapters(path)?, sheet)
    } else {
        let options = TagOptions {
            control: control.clone(),
            pictures: false,
        };
        let tags = tags::read(FileSource::open(&args.file)?, &options)?;
        let sheet = tags.get(&TagKey::Custom(CUE_SHEET.to_owned())).unwrap_or_default();
        (tags.chapters().to_vec(), sheet.as_bytes().to_vec())
    };
    let mut songs = songs(&chapters);
    add_performers(&mut songs, &tags::read_cue_performers(&sheet, &control.cancel)?);
    if songs.is_empty() {
        return Err(format!(
            "{} has no chapters, a cue sheet can be given with --chapters",
            args.file.display()
        )
        .into());
    }
    fs::create_dir_all(&args.output).map_err(|error| format!("cannot create {:?}: {error}", args.output))?;
    let extension = args.file.extension().unwrap_or_default().to_string_lossy();
    let targets: Vec<_> = songs
        .iter()
        .map(|song| args.output.join(song.file_name(&extension)))
        .collect();
    files::for_each(&targets, args.threads, args.json, |target| {
        let song = targets.iter().position(|known| known == target);
        let song = song.and_then(|index| songs.get(index));
        let song = song.ok_or_else(|| aldio::Error::unsupported("a file that is no song"))?;
        cut_song(&args.file, target, song, args.track, &control)
    })
}

impl Show for CutSong {
    fn status(&self) -> Status {
        Status::Good
    }

    fn to_json(&self, path: &Path) -> Value {
        json!({
            "path": path,
            "sample_rate": self.cut.sample_rate,
            "start_sample": self.cut.start,
            "end_sample": self.cut.end,
            "start": self.cut.start_time().as_secs_f64(),
            "end": self.cut.end_time().as_secs_f64(),
            "is_exact": self.cut.is_exact(),
            "is_tagged": self.is_tagged,
        })
    }

    fn write_text(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        let (start, end) = (self.cut.start_time().as_secs_f64(), self.cut.end_time().as_secs_f64());
        let accuracy = if self.cut.is_exact() {
            ""
        } else {
            ", not cut at the exact sample"
        };
        let tags = if self.is_tagged { "" } else { ", without tags" };
        writeln!(out, "{}: {start:.3} s to {end:.3} s{accuracy}{tags}", path.display())
    }
}
