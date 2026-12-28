//! An album in one file, taken apart into its songs.

use std::{fs, path::Path, time::Duration};

use super::{Cut, CutOptions, cut_file};
use crate::{
    control::Control,
    error::{Error, ErrorKind, Result},
    source::FileSource,
    tags::{self, Chapter, Performer, TagEdit, TagKey, TagOptions},
};

/// One song of an album, see [`songs`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Song {
    /// Counted from 1.
    pub number: usize,
    /// Songs of the album.
    pub count: usize,
    pub title: String,
    /// `None` for the artist of the album file, see [`add_performers`].
    pub artist: Option<String>,
    pub start: Duration,
    /// `None` for the end of the file.
    pub end: Option<Duration>,
}

/// What [`cut_song`] wrote.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct CutSong {
    pub cut: Cut,
    /// Whether the new file could take the title and the number. MPEG-TS, for example, has no place for them.
    pub is_tagged: bool,
}

const CUE_SHEET: &str = "CUESHEET";
/// What the album file says about its whole sound or about places in it.
const FIELDS_OF_THE_ALBUM_FILE: [&str; 5] = [
    CUE_SHEET,
    "REPLAYGAIN_TRACK_GAIN",
    "REPLAYGAIN_TRACK_PEAK",
    "REPLAYGAIN_TRACK_RANGE",
    "R128_TRACK_GAIN",
];
/// Bytes of a title in the name of a file, for which systems allow 255 at most.
const MAX_NAME_BYTES: usize = 180;

/// The songs that begin at the chapters of a file ([`tags::Tags::chapters`]) or of a cue sheet ([`tags::read_cue_sheet`]).
///
/// Together they have all of the sound: every song goes on up to the next one, whatever the chapters say about their ends, and what stands in front of the first chapter belongs to the first song. Of several chapters that begin at the same time only the first one counts.
pub fn songs(chapters: &[Chapter]) -> Vec<Song> {
    let mut chapters: Vec<_> = chapters.iter().collect();
    chapters.sort_by_key(|chapter| chapter.start);
    chapters.dedup_by_key(|chapter| chapter.start);
    let count = chapters.len();
    let ends = chapters.iter().skip(1).map(|next| Some(next.start)).chain([None]);
    let songs = chapters.iter().zip(ends).enumerate();
    songs
        .map(|(index, (chapter, end))| Song {
            number: index + 1,
            count,
            title: chapter.title.clone(),
            artist: None,
            start: if index == 0 { Duration::ZERO } else { chapter.start },
            end,
        })
        .collect()
}

/// Gives songs the artists that a cue sheet tells ([`tags::read_cue_performers`]), by the time at which they begin.
pub fn add_performers(songs: &mut [Song], performers: &[Performer]) {
    for song in songs {
        // The first song also has what stands in front of it, so the time in the sheet may lie behind its start.
        let performer = performers
            .iter()
            .find(|performer| performer.start >= song.start && song.end.is_none_or(|end| performer.start < end));
        if let Some(performer) = performer {
            song.artist = Some(performer.name.clone());
        }
    }
}

impl Song {
    /// A name such as `03 - Title.flac`, without anything that a file system refuses.
    pub fn file_name(&self, extension: &str) -> String {
        const LEAST_DIGITS: usize = 2;
        const REFUSED: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];
        let digits = self.count.to_string().len().max(LEAST_DIGITS);
        let mut name = format!("{:0digits$}", self.number);
        let mut title = String::new();
        for letter in self.title.trim().chars() {
            if title.len() + letter.len_utf8() > MAX_NAME_BYTES {
                break;
            }
            let is_refused = letter.is_control() || REFUSED.contains(&letter);
            title.push(if is_refused { '_' } else { letter });
        }
        // Windows drops them at the end of a name.
        let title = title.trim_end_matches(['.', ' ']);
        if !title.is_empty() {
            name.push_str(" - ");
            name.push_str(title);
        }
        if !extension.is_empty() {
            name.push('.');
            name.push_str(extension);
        }
        name
    }

    /// Everything about the album stays; its title and artist become those of the album when no other ones are known.
    fn edit(&self, album: Option<String>, album_artist: Option<String>) -> TagEdit {
        let mut edit = TagEdit {
            chapters: Some(Vec::new()),
            ..TagEdit::default()
        };
        for name in FIELDS_OF_THE_ALBUM_FILE {
            edit = edit.remove(TagKey::Custom(name.to_owned()));
        }
        if let Some(album) = album {
            edit = edit.set(TagKey::Album, album);
        }
        if let Some(artist) = &self.artist {
            if let Some(album_artist) = album_artist.filter(|album_artist| album_artist != artist) {
                edit = edit.set(TagKey::AlbumArtist, album_artist);
            }
            edit = edit.set(TagKey::Artist, artist.as_str()).remove(TagKey::ArtistSort);
        }
        edit = if self.title.is_empty() {
            edit.remove(TagKey::Title)
        } else {
            edit.set(TagKey::Title, self.title.as_str())
        };
        edit.set(TagKey::TrackNumber, self.number.to_string())
            .set(TagKey::TrackTotal, self.count.to_string())
    }
}

/// Copies one song into a file of its own like [`cut_file`], and changes its tags: title, artist when the song has one, number and number of songs are those of the song, and what only fits the whole file is removed. The output must not exist, and is only there afterwards when everything succeeded.
pub fn cut_song(
    input: impl AsRef<Path>,
    output: impl AsRef<Path>,
    song: &Song,
    track: Option<u32>,
    control: &Control,
) -> Result<CutSong> {
    let output = output.as_ref();
    let options = CutOptions {
        control: control.clone(),
        start: song.start,
        end: song.end,
        track,
    };
    let cut = cut_file(input, output, &options)?;
    match write_tags(output, song, control) {
        Ok(is_tagged) => Ok(CutSong { cut, is_tagged }),
        Err(error) => {
            // The first error matters more.
            drop(fs::remove_file(output));
            Err(error)
        }
    }
}

/// Takes chapters and cue sheets out of the tags of a new file. Tags that cannot be read or written stay as they are.
pub(super) fn remove_chapters(path: &Path, control: &Control) -> Result<()> {
    let is_serious = |error: &Error| matches!(error.kind(), ErrorKind::Cancelled | ErrorKind::Io);
    let options = TagOptions {
        control: control.clone(),
        pictures: false,
    };
    let found = match tags::read(FileSource::open(path)?, &options) {
        Err(error) if is_serious(&error) => return Err(error),
        Err(_) => return Ok(()),
        Ok(found) => found,
    };
    let sheet = TagKey::Custom(CUE_SHEET.to_owned());
    if found.chapters().is_empty() && found.get(&sheet).is_none() {
        return Ok(());
    }
    let edit = TagEdit {
        chapters: Some(Vec::new()),
        ..TagEdit::default()
    };
    match tags::write_file(path, &edit.remove(sheet), control) {
        Err(error) if is_serious(&error) => Err(error),
        _ => Ok(()),
    }
}

/// False when the format has no tags.
fn write_tags(path: &Path, song: &Song, control: &Control) -> Result<bool> {
    let options = TagOptions {
        control: control.clone(),
        pictures: false,
    };
    let old = match FileSource::open(path).and_then(|source| tags::read(source, &options)) {
        Err(error) if error.kind() == ErrorKind::Unsupported => return Ok(false),
        old => old?,
    };
    let is_album_known = old.get(&TagKey::Album).is_some();
    let title = old.get(&TagKey::Title).filter(|_| !is_album_known);
    let is_album_artist_known = old.get(&TagKey::AlbumArtist).is_some();
    let artist = old.get(&TagKey::Artist).filter(|_| !is_album_artist_known);
    let edit = song.edit(title.map(str::to_owned), artist.map(str::to_owned));
    match tags::write_file(path, &edit, control) {
        Err(error) if error.kind() == ErrorKind::Unsupported => Ok(false),
        result => result.map(|()| true),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chapter(seconds: u64, title: &str) -> Chapter {
        Chapter {
            start: Duration::from_secs(seconds),
            end: Some(Duration::from_secs(seconds + 1)),
            title: title.to_owned(),
        }
    }

    #[test]
    fn songs_have_all_of_the_sound() {
        let found = songs(&[
            chapter(20, "third"),
            chapter(2, "first"),
            chapter(10, "second"),
            chapter(10, "again"),
        ]);
        let found: Vec<_> = found
            .iter()
            .map(|song| {
                (
                    song.number,
                    &*song.title,
                    song.start.as_secs(),
                    song.end.map(|end| end.as_secs()),
                )
            })
            .collect();
        let expected = [
            (1, "first", 0, Some(10)),
            (2, "second", 10, Some(20)),
            (3, "third", 20, None),
        ];
        assert_eq!(found, expected);
        assert!(songs(&[]).is_empty());
    }

    #[test]
    fn performers_belong_to_the_songs_of_their_times() {
        let sheet = "TRACK 01 AUDIO\nPERFORMER \"A\"\nINDEX 01 00:02:00\nTRACK 02 AUDIO\nINDEX 01 00:10:00\nTRACK 03 AUDIO\nPERFORMER C\nINDEX 01 00:20:00\n";
        let cancel = crate::control::Cancel::default();
        let performers = tags::read_cue_performers(sheet.as_bytes(), &cancel).unwrap();
        let mut found = songs(&tags::read_cue_sheet(sheet.as_bytes(), &cancel).unwrap());
        add_performers(&mut found, &performers);
        let artists: Vec<_> = found.iter().map(|song| song.artist.as_deref()).collect();
        assert_eq!(artists, [Some("A"), None, Some("C")]);
    }

    #[test]
    fn names_can_be_files() {
        let named = |title: &str| songs(&[chapter(0, title)]).remove(0).file_name("flac");
        assert_eq!(named("AC/DC: what?"), "01 - AC_DC_ what_.flac");
        assert_eq!(named(" ... "), "01.flac");
        assert_eq!(named("End..."), "01 - End.flac");
        assert!(named(&"\u{17c}".repeat(500)).len() < 255);
        let many: Vec<_> = (0..100).map(|second| chapter(second, "")).collect();
        assert_eq!(songs(&many)[4].file_name(""), "005");
    }
}
