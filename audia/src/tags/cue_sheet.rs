//! Cue sheets, texts that tell where the songs of an album begin in one file of sound.

use std::{fmt::Write, time::Duration};

use super::{Chapter, text::from_utf8_or_latin1};
use crate::{
    bytes::ByteReader,
    control::Cancel,
    error::{Error, Result},
    media::Endian,
};

/// Name of the field in which programs keep such a text.
pub(super) const FIELD: &str = "CUESHEET";
/// The same as programs write it into APE tags, whose names look like words.
pub(super) const FIELD_OF_APE: &str = "Cuesheet";
/// Where a song itself begins, behind the pause in front of it, which has the number 0.
const START_INDEX: u32 = 1;
/// Of the two digits of a number.
pub(super) const MOST_SONGS: usize = 99;
const BYTE_ORDER_MARK: char = '\u{feff}';
/// Units of the last number of a time.
const FRAMES_PER_SECOND: u32 = 75;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    File,
    Track,
    Title,
    Performer,
    Index,
}

impl Command {
    const NAMES: [(&str, Self); 5] = [
        ("FILE", Self::File),
        ("TRACK", Self::Track),
        ("TITLE", Self::Title),
        ("PERFORMER", Self::Performer),
        ("INDEX", Self::Index),
    ];

    /// The command of a line and what follows it. All others tell nothing about chapters.
    fn split(line: &str) -> Option<(Self, &str)> {
        let (name, rest) = line.trim().split_once(char::is_whitespace)?;
        let known = Self::NAMES.iter().find(|(known, _)| known.eq_ignore_ascii_case(name))?;
        Some((known.1, rest.trim()))
    }
}

#[derive(Default)]
struct Song {
    title: String,
    performer: String,
    start: Option<Duration>,
}

/// Who plays the song that begins at a time, see [`read_cue_performers`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Performer {
    pub start: Duration,
    pub name: String,
}

/// Who plays the songs of a cue sheet, which chapters have no place for. Songs without a performer of their own are left out, and the result is empty where that of [`read_cue_sheet`] is.
pub fn read_cue_performers(data: &[u8], cancel: &Cancel) -> Result<Vec<Performer>> {
    let text = from_utf8_or_latin1(data);
    let songs = songs(text.trim_start_matches(BYTE_ORDER_MARK), cancel)?;
    let performer = |song: Song| {
        Some(Performer {
            start: song.start?,
            name: Some(song.performer).filter(|name| !name.is_empty())?,
        })
    };
    let mut performers: Vec<_> = songs.into_iter().filter_map(performer).collect();
    performers.sort_by_key(|performer| performer.start);
    Ok(performers)
}

/// The songs of a `.cue` file as chapters, for [`super::TagEdit::chapters`] or for playing one of them. Empty when the songs are in several files, or when it is no cue sheet at all.
pub fn read_cue_sheet(data: &[u8], cancel: &Cancel) -> Result<Vec<Chapter>> {
    let text = from_utf8_or_latin1(data);
    chapters(text.trim_start_matches(BYTE_ORDER_MARK), cancel)
}

fn check_count(chapters: &[Chapter]) -> Result<()> {
    if chapters.len() > MOST_SONGS {
        return Err(Error::limit("the number of songs in a cue sheet", MOST_SONGS));
    }
    Ok(())
}

/// The text of a `.cue` file that stands beside a file of sound with this name. Times are rounded to a 75th of a second, and the ends of the chapters have no place in it.
pub fn write_cue_sheet(file_name: &str, chapters: &[Chapter]) -> Result<String> {
    check_count(chapters)?;
    let kind = if has_ending(file_name, "mp3") { "MP3" } else { "WAVE" };
    let mut text = format!("FILE {} {kind}\r\n", quoted(file_name));
    for (number, chapter) in (1..).zip(chapters) {
        push_song(&mut text, number, chapter, &[]);
    }
    Ok(text)
}

/// `known` are the other lines of the same song with its place, none when only the chapter tells it.
fn push_song(text: &mut String, number: u32, chapter: &Chapter, known: &[&str]) {
    let _ = write!(text, "  TRACK {number:02} AUDIO\r\n");
    if !chapter.title.is_empty() {
        let _ = write!(text, "    TITLE {}\r\n", quoted(&chapter.title));
    }
    for line in known {
        let _ = write!(text, "    {line}\r\n");
    }
    if known.is_empty() {
        let frames = nearest_frame(chapter.start);
        let (seconds, frames) = (frames / FRAMES_PER_SECOND, frames % FRAMES_PER_SECOND);
        let (minutes, seconds) = (seconds / 60, seconds % 60);
        let _ = write!(
            text,
            "    INDEX {START_INDEX:02} {minutes:02}:{seconds:02}:{frames:02}\r\n"
        );
    }
}

/// What becomes of a sheet in a tag that has chapters of its own kind as well. Some players only look at the sheet, so it follows them.
pub(super) enum Fate {
    /// Its songs lie in other files, or it has none.
    Kept,
    Removed,
    Replaced(String),
}

pub(super) fn fate_of(sheet: &str, new: &[Chapter], cancel: &Cancel) -> Result<Fate> {
    if chapters(sheet, cancel)?.is_empty() {
        return Ok(Fate::Kept);
    }
    if !(1..=MOST_SONGS).contains(&new.len()) {
        return Ok(Fate::Removed);
    }
    with_songs(sheet, new, cancel).map(Fate::Replaced)
}

/// A sheet inside of a tag with other songs, whose times are rounded to a 75th of a second. What `old` says about the album stays, and so does what it says about songs that begin where they did.
pub(super) fn with_songs(old: &str, chapters: &[Chapter], cancel: &Cancel) -> Result<String> {
    /// Programs that read a sheet inside of a tag know its file, but want the line.
    const ANY_FILE: &str = "FILE \"image.wav\" WAVE\r\n";
    #[derive(Default)]
    struct Known<'a> {
        start: Option<Duration>,
        lines: Vec<&'a str>,
    }
    check_count(chapters)?;
    let mut text = String::new();
    let mut songs = Vec::<Known<'_>>::new();
    let mut has_file = false;
    let lines = old.trim_start_matches(BYTE_ORDER_MARK).lines().map(str::trim);
    for (step, line) in lines.filter(|line| !line.is_empty()).enumerate() {
        cancel.check_step(step)?;
        let command = Command::split(line);
        match (command, songs.last_mut()) {
            (Some((Command::Track, _)), _) => songs.push(Known::default()),
            // The chapters have their own titles, and all of them are in one file.
            (Some((Command::Title | Command::File, _)), Some(_)) => {}
            (command, Some(song)) => {
                if let Some((Command::Index, rest)) = command {
                    song.start = song.start.or_else(|| start_of(rest));
                }
                song.lines.push(line);
            }
            (command, None) => {
                has_file |= matches!(command, Some((Command::File, _)));
                let _ = write!(text, "{line}\r\n");
            }
        }
    }
    if !has_file {
        text.push_str(ANY_FILE);
    }
    for (number, chapter) in (1..).zip(chapters) {
        let place = nearest_frame(chapter.start);
        let known = songs
            .iter()
            .find(|song| song.start.is_some_and(|start| nearest_frame(start) == place));
        push_song(
            &mut text,
            number,
            chapter,
            known.map_or(&[][..], |song| song.lines.as_slice()),
        );
    }
    Ok(text)
}

fn has_ending(file_name: &str, ending: &str) -> bool {
    let found = file_name.rsplit_once('.');
    found.is_some_and(|(_, found)| found.eq_ignore_ascii_case(ending))
}

/// Cue sheets have no way to write quotation marks or ends of lines inside of a text.
fn quoted(text: &str) -> String {
    let text = text.replace('"', "'").replace(char::is_control, " ");
    format!("\"{text}\"")
}

fn nearest_frame(time: Duration) -> u32 {
    const NANOSECONDS: u128 = 1_000_000_000;
    let frames = (time.as_nanos() * u128::from(FRAMES_PER_SECOND) + NANOSECONDS / 2) / NANOSECONDS;
    u32::try_from(frames).unwrap_or(u32::MAX)
}

/// None when they are in several files, because the text does not belong to this one alone then.
fn songs(text: &str, cancel: &Cancel) -> Result<Vec<Song>> {
    let mut songs = Vec::<Song>::new();
    let mut files = 0;
    for (step, line) in text.lines().enumerate() {
        cancel.check_step(step)?;
        let Some((command, rest)) = Command::split(line) else {
            continue;
        };
        match (command, songs.last_mut()) {
            (Command::File, _) => files += 1,
            (Command::Track, _) => songs.push(Song::default()),
            (Command::Title, Some(song)) => song.title = rest.trim_matches('"').to_owned(),
            (Command::Performer, Some(song)) => song.performer = rest.trim_matches('"').trim().to_owned(),
            (Command::Index, Some(song)) => song.start = song.start.or_else(|| start_of(rest)),
            // What stands in front of the first song is about the album.
            (Command::Title | Command::Performer | Command::Index, None) => {}
        }
    }
    if files > 1 {
        songs.clear();
    }
    Ok(songs)
}

/// The songs as chapters, none when they are in several files.
pub(super) fn chapters(text: &str, cancel: &Cancel) -> Result<Vec<Chapter>> {
    let chapter = |song: Song| {
        Some(Chapter {
            start: song.start?,
            end: None,
            title: song.title,
        })
    };
    let mut chapters: Vec<_> = songs(text, cancel)?.into_iter().filter_map(chapter).collect();
    chapters.sort_by_key(|chapter| chapter.start);
    Ok(chapters)
}

/// The songs of a block `CUESHEET` of FLAC, which has no titles. What is cut off is left out.
pub(super) fn of_block(block: &[u8], sample_rate: u32) -> Vec<Chapter> {
    /// Number of the disc, length of what precedes the first song, and flags.
    const HEADER_BYTES: usize = 128 + 8 + 259;
    let mut reader = ByteReader::new(block, 0, Endian::Big, "a cue sheet");
    let mut chapters = Vec::new();
    let count = reader.bytes(HEADER_BYTES).and_then(|_| byte(&mut reader)).unwrap_or(0);
    for _ in 0..count {
        let Ok(start) = start_in_block(&mut reader) else {
            break;
        };
        if let Some(start) = start {
            let nanoseconds = u128::from(start) * 1_000_000_000 / u128::from(sample_rate.max(1));
            chapters.push(Chapter {
                start: Duration::from_nanos(u64::try_from(nanoseconds).unwrap_or(u64::MAX)),
                end: None,
                title: String::new(),
            });
        }
    }
    chapters.sort_by_key(|chapter| chapter.start);
    chapters
}

fn byte(reader: &mut ByteReader<'_>) -> Result<u8> {
    let [byte] = reader.array()?;
    Ok(byte)
}

/// The sample with which the next track of a block begins, `None` for the end of the disc, which is a track too.
fn start_in_block(reader: &mut ByteReader<'_>) -> Result<Option<u64>> {
    /// Of a compact disc and of anything else.
    const ENDS: [u8; 2] = [170, 255];
    /// Name of the recording and flags.
    const MIDDLE_BYTES: usize = 12 + 14;
    const RESERVED_BYTES: usize = 3;
    let place = reader.u64()?;
    let number = byte(reader)?;
    reader.bytes(MIDDLE_BYTES)?;
    let mut start = place;
    for _ in 0..byte(reader)? {
        let offset = reader.u64()?;
        if u32::from(byte(reader)?) == START_INDEX {
            start = place.saturating_add(offset);
        }
        reader.bytes(RESERVED_BYTES)?;
    }
    Ok((!ENDS.contains(&number)).then_some(start))
}

/// The time in `01 mm:ss:ff`, `None` for other numbers in front of it.
fn start_of(index: &str) -> Option<Duration> {
    let (number, time) = index.split_once(char::is_whitespace)?;
    if number.parse() != Ok(START_INDEX) {
        return None;
    }
    let mut parts = time.trim().split(':').map(str::parse::<u32>);
    let mut next = || parts.next()?.ok();
    let (minutes, seconds, frames) = (next()?, next()?, next()?);
    if seconds >= 60 || frames >= FRAMES_PER_SECOND {
        return None;
    }
    let whole = Duration::from_secs(u64::from(minutes) * 60 + u64::from(seconds));
    Some(whole + Duration::from_secs(u64::from(frames)) / FRAMES_PER_SECOND)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SHEET: &str = "REM GENRE Jazz\r\nTITLE \"Album\"\r\nFILE \"album.wav\" WAVE\r\n  TRACK 01 AUDIO\r\n    TITLE \"One \"\r\n    INDEX 01 00:00:00\r\n  track 02 AUDIO\r\n    PERFORMER \"Name\"\r\n    TITLE Two words\r\n    INDEX 00 03:59:00\r\n    INDEX 01 61:02:15\r\n";

    #[test]
    fn songs_begin_behind_their_pauses() {
        let found = chapters(SHEET, &Cancel::default()).unwrap();
        let found: Vec<_> = found
            .iter()
            .map(|chapter| (chapter.start.as_millis(), chapter.title.as_str()))
            .collect();
        assert_eq!(found, [(0, "One "), (3_662_200, "Two words")]);
    }

    #[test]
    fn performers_of_songs_are_not_those_of_the_album() {
        let found = |text: &str| read_cue_performers(text.as_bytes(), &Cancel::default()).unwrap();
        let expected = Performer {
            start: Duration::from_millis(3_662_200),
            name: "Name".to_owned(),
        };
        assert_eq!(found(SHEET), [expected]);
        assert_eq!(found(&format!("PERFORMER \"Album\"\r\n{SHEET}")).len(), 1);
        assert!(found(&format!("FILE \"other.wav\" WAVE\r\n{SHEET}")).is_empty());
    }

    #[test]
    fn a_written_sheet_is_read_again() {
        let chapter = |frames: u64, title: &str| Chapter {
            start: Duration::from_secs(frames) / FRAMES_PER_SECOND,
            end: None,
            title: title.to_owned(),
        };
        let songs = [
            chapter(0, "One"),
            chapter(1, ""),
            chapter(75 * 3600 + 74, "Tr\u{f3}jka"),
        ];
        let text = write_cue_sheet("album.MP3", &songs).unwrap();
        assert!(
            text.starts_with("FILE \"album.MP3\" MP3\r\n  TRACK 01 AUDIO\r\n"),
            "{text}"
        );
        assert!(text.ends_with("    INDEX 01 60:00:74\r\n"), "{text}");
        let read = |data: &[u8]| read_cue_sheet(data, &Cancel::default()).unwrap();
        assert_eq!(read(text.as_bytes()), songs);
        assert_eq!(read(format!("\u{feff}{text}").as_bytes()), songs);
        let text = write_cue_sheet("a.flac", &[chapter(0, "a \"b\"\nc")]).unwrap();
        assert_eq!(read(text.as_bytes()), [chapter(0, "a 'b' c")]);
        write_cue_sheet("a.flac", &vec![chapter(0, ""); 100]).unwrap_err();
    }

    #[test]
    fn songs_that_stay_keep_what_is_known_of_them() {
        let chapter = |milliseconds, title: &str| Chapter {
            start: Duration::from_millis(milliseconds),
            end: None,
            title: title.to_owned(),
        };
        let cancel = Cancel::default();
        let songs = [chapter(0, "New"), chapter(2000, "Between"), chapter(3_662_200, "")];
        let text = with_songs(SHEET, &songs, &cancel).unwrap();
        assert_eq!(chapters(&text, &cancel).unwrap(), songs);
        let expected = "REM GENRE Jazz\r\nTITLE \"Album\"\r\nFILE \"album.wav\" WAVE\r\n  TRACK 01 AUDIO\r\n    TITLE \"New\"\r\n    INDEX 01 00:00:00\r\n  TRACK 02 AUDIO\r\n    TITLE \"Between\"\r\n    INDEX 01 00:02:00\r\n  TRACK 03 AUDIO\r\n    PERFORMER \"Name\"\r\n    INDEX 00 03:59:00\r\n    INDEX 01 61:02:15\r\n";
        assert_eq!(text, expected);
        let text = with_songs("", &songs, &cancel).unwrap();
        assert!(text.starts_with("FILE "));
        assert_eq!(chapters(&text, &cancel).unwrap(), songs);
        with_songs("", &vec![chapter(0, ""); 100], &cancel).unwrap_err();
    }

    #[test]
    fn a_block_of_flac_tells_samples() {
        let index = |offset: u64, number: u8| [&offset.to_be_bytes()[..], &[number, 0, 0, 0]].concat();
        let track = |place: u64, number: u8, indexes: &[Vec<u8>]| {
            let end = [indexes.len() as u8];
            [&place.to_be_bytes()[..], &[number], &[0; 26], &end, &indexes.concat()].concat()
        };
        let block = [
            &[0; 395][..],
            &[3],
            &track(0, 1, &[index(0, 1)]),
            &track(88_200, 2, &[index(0, 0), index(22_050, 1)]),
            &track(441_000, 170, &[]),
        ]
        .concat();
        let starts = |block: &[u8]| -> Vec<_> {
            let found = of_block(block, 44_100);
            found.iter().map(|chapter| chapter.start.as_millis()).collect()
        };
        assert_eq!(starts(&block), [0, 2500]);
        assert_eq!(starts(&block[..500]), [0]);
        assert!(starts(&[]).is_empty());
    }

    #[test]
    fn what_makes_no_sense_is_left_out() {
        let count = |text: &str| chapters(text, &Cancel::default()).unwrap().len();
        assert_eq!(count(&format!("{SHEET}FILE \"second.wav\" WAVE\n")), 0);
        for index in [
            "01 00:60:00",
            "01 00:00:75",
            "01 00:00",
            "02 00:00:00",
            "01",
            "x 00:00:00",
            "01 a:b:c",
        ] {
            assert_eq!(count(&format!("TRACK 01 AUDIO\nINDEX {index}")), 0, "{index}");
        }
        assert_eq!(count("INDEX 01 00:00:00\nTITLE x"), 0);
        assert_eq!(count(""), 0);
    }
}
