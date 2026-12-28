use std::{
    io::{self, Write},
    path::Path,
};

use widoe::ContainerFormat;

/// Of a new file of this name, where the library can begin one for packets of any file.
pub(crate) fn container_of(path: &Path) -> Option<ContainerFormat> {
    ContainerFormat::of_path(path).filter(|format| matches!(format, ContainerFormat::Mp4 | ContainerFormat::Matroska))
}

pub(crate) fn tell_lost_tracks(tracks: &[u32]) -> io::Result<()> {
    let mut err = io::stderr();
    for track in tracks {
        writeln!(err, "track {track} has no place in a file of the other container")?;
    }
    Ok(())
}
