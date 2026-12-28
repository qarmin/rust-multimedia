//! Frames of ID3v2 that tell times: synchronised lyrics and chapters.

use std::{fmt::Write, time::Duration};

use super::{
    Chapter,
    data::{MAX_ITEMS, Parts, Shared},
    id3_frame::{Frame, Version, push_frame, read_frame},
    id3_text::{Encoding, decode, encode, split_text},
    text::until_zero,
};
use crate::{control::Cancel, error::Result};

const TITLE: [u8; 4] = *b"TIT2";
const OLD_TITLE: [u8; 4] = *b"TT2\0";
const TIME_BYTES: usize = 4;
pub(super) const CHAPTER: [u8; 4] = *b"CHAP";
/// The table of contents.
pub(super) const CHAPTER_LIST: [u8; 4] = *b"CTOC";
/// Units of times and the kind of the text in `SYLT`.
const FRAMES: u8 = 1;
const MILLISECONDS: u8 = 2;
const IS_LYRICS: u8 = 1;
/// A time or a place that is not told.
const UNTOLD: u32 = u32::MAX;

/// Length of the frames of MPEG audio behind a tag.
#[derive(Debug, Clone, Copy)]
pub(super) struct FrameLength {
    pub(super) samples: u32,
    pub(super) sample_rate: u32,
}

impl FrameLength {
    /// Milliseconds up to the start of a frame.
    fn start_of(self, frame: u32) -> u32 {
        let samples = u128::from(frame) * u128::from(self.samples);
        u32::try_from(samples * 1000 / u128::from(self.sample_rate.max(1))).unwrap_or(u32::MAX)
    }
}

/// The body of a frame `SYLT` as the lines of an LRC file. `None` for times that count frames of an unknown length, and for what is broken.
pub(super) fn synchronised_lyrics(body: &[u8], length: Option<FrameLength>, cancel: &Cancel) -> Result<Option<String>> {
    let Some((&[encoding, _, _, _, unit, _kind], rest)) = body.split_first_chunk::<6>() else {
        return Ok(None);
    };
    let length = match (unit, length) {
        (MILLISECONDS, _) => None,
        (FRAMES, Some(length)) => Some(length),
        _ => return Ok(None),
    };
    let encoding = Encoding::of_byte(encoding);
    let (_description, mut rest) = split_text(encoding, rest);
    let mut pieces = Vec::new();
    while !rest.is_empty() && pieces.len() < MAX_ITEMS {
        cancel.check()?;
        let (text, behind) = split_text(encoding, rest);
        let Some((&time, behind)) = behind.split_first_chunk::<TIME_BYTES>() else {
            break;
        };
        let text = decode(encoding, text, cancel)?.concat();
        let time = u32::from_be_bytes(time);
        pieces.push((length.map_or(time, |length| length.start_of(time)), text));
        rest = behind;
    }
    if pieces.is_empty() {
        return Ok(None);
    }
    // Syllables follow each other, and only the first one of a line begins with a line feed.
    let has_syllables = pieces.iter().skip(1).any(|(_, text)| text.starts_with(['\n', '\r']));
    let mut lines = String::new();
    for (index, (time, text)) in pieces.iter().enumerate() {
        if index == 0 || !has_syllables || text.starts_with(['\n', '\r']) {
            if index > 0 {
                lines.push('\n');
            }
            let (minutes, seconds) = (time / 60_000, time / 1000 % 60);
            let hundredths = time / 10 % 100;
            let _ = write!(lines, "[{minutes:02}:{seconds:02}.{hundredths:02}]");
        }
        lines.push_str(text.trim_matches(['\n', '\r']));
    }
    Ok(Some(lines))
}

/// The body of a frame `SYLT` for the lines of an LRC file. `None` when a line has no time, because it would be lost.
pub(super) fn synchronised_body(encoding: Encoding, lines: &str) -> Option<Vec<u8>> {
    let mut pieces = Vec::new();
    for line in lines.lines().filter(|line| !line.trim().is_empty()) {
        let (time, mut text) = split_time(line)?;
        let mut times = vec![time];
        // A line that is sung several times has all of its times in front.
        while let Some((time, behind)) = split_time(text) {
            times.push(time);
            text = behind;
        }
        if text.contains('\0') {
            return None;
        }
        pieces.extend(times.into_iter().map(|time| (time, text)));
    }
    if pieces.is_empty() {
        return None;
    }
    pieces.sort_by_key(|&(time, _)| time);
    let mut body = vec![encoding as u8];
    body.extend(b"und");
    body.extend([MILLISECONDS, IS_LYRICS]);
    body.extend(encoding.terminated(""));
    for (time, text) in pieces {
        body.extend(encoding.terminated(text));
        body.extend(time.to_be_bytes());
    }
    Some(body)
}

/// The time `[mm:ss.xx]` in front of a line, in milliseconds, and what follows it.
fn split_time(line: &str) -> Option<(u32, &str)> {
    const FRACTION_DIGITS: usize = 3;
    let (time, text) = line.strip_prefix('[')?.split_once(']')?;
    let (minutes, rest) = time.split_once(':')?;
    let (seconds, fraction) = rest.split_once('.').unwrap_or((rest, "0"));
    let is_number = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    if ![minutes, seconds, fraction].into_iter().all(is_number) {
        return None;
    }
    let seconds: u32 = seconds.parse().ok().filter(|&seconds| seconds < 60)?;
    let digits = fraction.bytes().chain(std::iter::repeat(b'0')).take(FRACTION_DIGITS);
    let milliseconds = digits.fold(0, |number, digit| number * 10 + u32::from(digit - b'0'));
    let time = minutes.parse::<u32>().ok()?.checked_mul(60_000)?;
    Some((time.checked_add(seconds * 1000 + milliseconds)?, text))
}

/// Frames for chapters, which are in the order of their times, and their table of contents.
pub(super) fn chapter_frames(version: Version, chapters: &[Chapter], cancel: &Cancel) -> Result<Vec<Frame>> {
    /// The table is the only one, and the chapters stand in their order.
    const TOP_AND_ORDERED: u8 = 3;
    let milliseconds = |time: Duration| u32::try_from(time.as_millis()).unwrap_or(UNTOLD);
    let new = |id: [u8; 4], body: Vec<u8>| Frame {
        id,
        flags: 0,
        body: body.into(),
    };
    let mut frames = Vec::new();
    let mut names = Vec::new();
    for (index, chapter) in chapters.iter().enumerate() {
        cancel.check()?;
        let next = chapters.get(index + 1).map(|next| next.start);
        let name = format!("chp{index}\0").into_bytes();
        names.extend_from_slice(&name);
        let mut body = Parts::from(name);
        body.push(&milliseconds(chapter.start).to_be_bytes());
        body.push(&chapter.end.or(next).map_or(UNTOLD, milliseconds).to_be_bytes());
        // Places in the file, instead of which the times count.
        body.push(&[u8::MAX; 2 * TIME_BYTES]);
        let encoding = Encoding::for_text(&chapter.title, version == Version::V4);
        let title = new(TITLE, encode(encoding, &[chapter.title.as_str()], true));
        push_frame(&mut body, version, &title);
        frames.push(Frame {
            id: CHAPTER,
            flags: 0,
            body: body.joined(cancel)?,
        });
    }
    // Its count has only one byte, and the chapters are found without it.
    if let Some(count) = u8::try_from(chapters.len()).ok().filter(|&count| count > 0) {
        let mut body = b"toc\0".to_vec();
        body.extend([TOP_AND_ORDERED, count]);
        body.extend(names);
        frames.push(new(CHAPTER_LIST, body));
    }
    Ok(frames)
}

/// The body of a frame `CHAP`. Its title is in a frame inside of it.
pub(super) fn chapter(version: Version, body: &[u8], cancel: &Cancel) -> Result<Option<Chapter>> {
    /// Start and end, first in milliseconds and then as places in the file.
    const PLACES_BYTES: usize = 4 * TIME_BYTES;
    let name = until_zero(body);
    let places = body
        .get(name.len() + 1..)
        .and_then(|rest| rest.split_first_chunk::<PLACES_BYTES>());
    let Some((&[s3, s2, s1, s0, e3, e2, e1, e0, ..], frames)) = places else {
        return Ok(None);
    };
    let start = u32::from_be_bytes([s3, s2, s1, s0]);
    let end = u32::from_be_bytes([e3, e2, e1, e0]);
    let frames = Shared::from(frames.to_vec());
    let mut rest = frames.bytes();
    let mut title = String::new();
    while rest.first().is_some_and(|&byte| byte != 0) {
        cancel.check()?;
        let Some((frame, behind)) = read_frame(version, &frames, rest, cancel)? else {
            break;
        };
        if matches!(frame.id, TITLE | OLD_TITLE) {
            title = title_of(version, &frame, cancel)?;
        }
        rest = behind;
    }
    Ok(Some(Chapter {
        start: Duration::from_millis(u64::from(start)),
        end: (end > start && end != UNTOLD).then(|| Duration::from_millis(u64::from(end))),
        title,
    }))
}

fn title_of(version: Version, frame: &Frame, cancel: &Cancel) -> Result<String> {
    let content = frame.content(version, cancel)?;
    let Some((&encoding, text)) = content.as_deref().and_then(<[u8]>::split_first) else {
        return Ok(String::new());
    };
    let texts = decode(Encoding::of_byte(encoding), text, cancel)?;
    Ok(texts.into_iter().next().unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_and_syllables_become_lrc() {
        let lyrics = |body: &[u8]| synchronised_lyrics(body, None, &Cancel::default()).unwrap();
        let lines = b"\0eng\x02\x01\0first\0\0\0\x04\xd2second\0\0\x01\0\0";
        assert_eq!(lyrics(lines).unwrap(), "[00:01.23]first\n[01:05.53]second");
        let syllables = b"\0eng\x02\x01what\0one \0\0\0\0\0two\0\0\0\x03\xe8\nthree\0\0\0\x07\xd0";
        assert_eq!(lyrics(syllables).unwrap(), "[00:00.00]one two\n[00:02.00]three");
        let in_frames = b"\0eng\x01\x01\0first\0\0\0\x01\xf4";
        assert_eq!(lyrics(in_frames), None);
        let length = FrameLength {
            samples: 1152,
            sample_rate: 48_000,
        };
        let found = synchronised_lyrics(in_frames, Some(length), &Cancel::default()).unwrap();
        assert_eq!(found.unwrap(), "[00:12.00]first");
        assert_eq!(lyrics(b"\0eng\x02\x01\0"), None);
        assert_eq!(lyrics(b"\0en"), None);
    }

    #[test]
    fn lrc_becomes_lines_again() {
        let cancel = Cancel::default();
        for encoding in [Encoding::Latin1, Encoding::Utf16, Encoding::Utf8] {
            let again = |lines: &str| {
                let body = synchronised_body(encoding, lines)?;
                synchronised_lyrics(&body, None, &cancel).unwrap()
            };
            let lines = "[00:01.23]first\n[61:05.53] second";
            assert_eq!(again(lines).as_deref(), Some(lines));
            let twice = again("[00:02][00:01.5]twice\n\n[00:01.75]once\n");
            let expected = "[00:01.50]twice\n[00:01.75]once\n[00:02.00]twice";
            assert_eq!(twice.as_deref(), Some(expected));
            for lines in [
                "",
                "text",
                "[ar:Name]\n[00:01.00]a",
                "[00:61.00]a",
                "[99999999:00.00]a",
                "[00:01.00]a\0b",
            ] {
                assert_eq!(again(lines), None, "{lines}");
            }
        }
    }

    #[test]
    fn written_chapters_are_read_again() {
        let chapter_at = |start, end: Option<u64>, title: &str| Chapter {
            start: Duration::from_millis(start),
            end: end.map(Duration::from_millis),
            title: title.to_owned(),
        };
        let chapters = [
            chapter_at(0, None, "one"),
            chapter_at(1500, Some(2000), "\u{17c}\u{f3}\u{142}\u{107}"),
            chapter_at(3000, None, ""),
        ];
        let cancel = Cancel::default();
        for version in [Version::V3, Version::V4] {
            let frames = chapter_frames(version, &chapters, &cancel).unwrap();
            let (list, frames) = frames.split_last().unwrap();
            assert_eq!(list.id, CHAPTER_LIST);
            assert_eq!(list.body.bytes(), b"toc\0\x03\x03chp0\0chp1\0chp2\0");
            let found: Vec<_> = frames
                .iter()
                .map(|frame| chapter(version, frame.body.bytes(), &cancel).unwrap().unwrap())
                .collect();
            let [first, others @ ..] = &chapters;
            assert_eq!(found[0].end, Some(Duration::from_millis(1500)));
            assert_eq!(found[0].title, first.title);
            assert_eq!(found[1..], *others);
        }
        assert!(chapter_frames(Version::V4, &[], &cancel).unwrap().is_empty());
    }

    #[test]
    fn chapters_have_times_and_a_title() {
        let body = b"ch1\0\0\0\x03\xe8\0\0\x07\xd0\xff\xff\xff\xff\xff\xff\xff\xffTIT2\0\0\0\x04\0\0\0one";
        let found = chapter(Version::V3, body, &Cancel::default()).unwrap().unwrap();
        assert_eq!(found.start, Duration::from_secs(1));
        assert_eq!(found.end, Some(Duration::from_secs(2)));
        assert_eq!(found.title, "one");
        assert_eq!(chapter(Version::V3, b"ch1\0\0", &Cancel::default()).unwrap(), None);
        assert_eq!(chapter(Version::V3, b"", &Cancel::default()).unwrap(), None);
    }
}
