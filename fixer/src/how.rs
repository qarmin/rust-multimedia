//! What the libraries are told about a repair, by the user and then by `check` to its workers.

use std::{ffi::OsString, fs, path::PathBuf};

use audia::FileSource;
use vidia::{Limits, MappedFile};

/// The defaults are those of the libraries.
#[derive(Debug, Clone, Default, clap::Args)]
pub struct How {
    /// Intact file from the same camera or program, for files that lost their description. May be given several times: pictures and video
    /// take the one that fits best, sound the first one that can be used
    #[arg(long, value_name = "FILE")]
    pub reference: Vec<PathBuf>,
    /// Video: leave out damaged pictures and those predicted from them
    #[arg(long)]
    pub only_whole: bool,
    /// Video: leave all times as they are, instead of shortening long stretches that lost everything
    #[arg(long)]
    pub keep_gaps: bool,
}

impl How {
    /// The same for a worker.
    pub fn arguments(&self) -> Vec<OsString> {
        let references = self.reference.iter();
        let references = references.flat_map(|path| [OsString::from("--reference"), path.clone().into_os_string()]);
        let switches = [(self.only_whole, "--only-whole"), (self.keep_gaps, "--keep-gaps")];
        let switches = switches.into_iter().filter(|(is_on, _)| *is_on);
        references
            .chain(switches.map(|(_, name)| OsString::from(name)))
            .collect()
    }

    pub fn of_pictures(&self) -> Result<Vec<Vec<u8>>, String> {
        let read = |path: &PathBuf| fs::read(path).map_err(|error| format!("{}: {error}", path.display()));
        self.reference.iter().map(read).collect()
    }

    pub fn of_videos(&self) -> Result<Vec<vidia::repair::Reference>, String> {
        let read = |path: &PathBuf| vidia::repair::Reference::new(&MappedFile::open(path)?, Limits::default());
        let named = |path: &PathBuf| read(path).map_err(|error| format!("{}: {error}", path.display()));
        self.reference.iter().map(named).collect()
    }

    /// Without the files that are none for sound, which only MP4, WAV and Ogg with Vorbis can be.
    pub fn of_sound(&self) -> Vec<audia::repair::Reference> {
        let read = |path: &PathBuf| {
            let read = FileSource::open(path)
                .and_then(|file| audia::repair::Reference::read(file, &audia::Control::default()));
            read.map_err(|error| log::warn!("{} is no reference: {error}", path.display()))
                .ok()
        };
        self.reference.iter().filter_map(read).collect()
    }
}
