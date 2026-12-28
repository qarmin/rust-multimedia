//! Chapters that are neither frames of ID3v2 nor elements of Matroska: the box `chpl`, which Nero began, and the comments `CHAPTER001` and `CHAPTER001NAME`.

use std::{collections::BTreeMap, time::Duration};

use super::{Chapter, text::from_utf8_or_latin1};
use crate::{
    control::Cancel,
    error::{Error, Result},
};

const COMMENT: &str = "CHAPTER";
const COMMENT_NAME: &str = "NAME";
const COMMENT_DIGITS: usize = 3;
/// What three digits can count.
const MOST_IN_COMMENTS: usize = 999;
const NANOSECONDS_PER_TICK: u64 = 100;

/// The body of a box `chpl`. What is cut off is left out.
pub(super) fn of_nero(body: &[u8], cancel: &Cancel) -> Result<Vec<Chapter>> {
    /// Version, flags and four bytes that mean nothing; the first version does not have the latter.
    const HEADER_BYTES: usize = 8;
    const OLD_HEADER_BYTES: usize = 4;
    let header_bytes = if body.first() == Some(&0) {
        OLD_HEADER_BYTES
    } else {
        HEADER_BYTES
    };
    let mut chapters = Vec::new();
    let Some((&count, mut rest)) = body.get(header_bytes..).and_then(<[u8]>::split_first) else {
        return Ok(chapters);
    };
    for _ in 0..count {
        cancel.check()?;
        let Some((&time, behind)) = rest.split_first_chunk::<8>() else {
            break;
        };
        let split = behind
            .split_first()
            .and_then(|(&len, behind)| behind.split_at_checked(len.into()));
        let Some((title, behind)) = split else {
            break;
        };
        chapters.push(Chapter {
            start: Duration::from_nanos(u64::from_be_bytes(time).saturating_mul(NANOSECONDS_PER_TICK)),
            end: None,
            title: from_utf8_or_latin1(title),
        });
        rest = behind;
    }
    chapters.sort_by_key(|chapter| chapter.start);
    Ok(chapters)
}

/// The body of a box `chpl` with these chapters. Titles have up to 255 bytes there and longer ones are cut off.
pub(super) fn to_nero(chapters: &[Chapter]) -> Result<Vec<u8>> {
    /// Version 1, flags and four bytes that mean nothing.
    const HEADER: [u8; 8] = [1, 0, 0, 0, 0, 0, 0, 0];
    let count = u8::try_from(chapters.len()).map_err(|_| Error::limit("the number of chapters in MP4", u8::MAX))?;
    let mut body = HEADER.to_vec();
    body.push(count);
    for chapter in chapters {
        let ticks = chapter.start.as_nanos() / u128::from(NANOSECONDS_PER_TICK);
        body.extend(u64::try_from(ticks).unwrap_or(u64::MAX).to_be_bytes());
        let len = chapter.title.floor_char_boundary(u8::MAX.into());
        let title = chapter.title.as_bytes().get(..len).unwrap_or_default();
        body.push(title.len() as u8);
        body.extend_from_slice(title);
    }
    Ok(body)
}

/// Comments with these chapters.
pub(super) fn to_comments(chapters: &[Chapter]) -> Result<Vec<String>> {
    if chapters.len() > MOST_IN_COMMENTS {
        return Err(Error::limit(
            "the number of chapters in Vorbis Comment",
            MOST_IN_COMMENTS,
        ));
    }
    let comments = chapters.iter().zip(1..).flat_map(|(chapter, number): (_, u32)| {
        let seconds = chapter.start.as_secs();
        let (hours, minutes) = (seconds / 3600, seconds / 60 % 60);
        let (seconds, milliseconds) = (seconds % 60, chapter.start.subsec_millis());
        let name = format!("{COMMENT}{number:0COMMENT_DIGITS$}");
        [
            format!("{name}={hours:02}:{minutes:02}:{seconds:02}.{milliseconds:03}"),
            format!("{name}{COMMENT_NAME}={}", chapter.title),
        ]
    });
    Ok(comments.collect())
}

/// Whether a comment tells something about a chapter, also such as `CHAPTER001URL`.
pub(super) fn is_of_chapter(name: &str) -> bool {
    let split = name.split_at_checked(COMMENT.len());
    split.is_some_and(|(start, rest)| {
        let digits = rest.get(..COMMENT_DIGITS).unwrap_or_default();
        start.eq_ignore_ascii_case(COMMENT) && !digits.is_empty() && digits.bytes().all(|digit| digit.is_ascii_digit())
    })
}

/// Chapters among comments, each made of a time and of a name with the same number.
pub(super) fn of_comments<'a>(
    comments: impl Iterator<Item = (String, &'a [u8])>,
    cancel: &Cancel,
) -> Result<Vec<Chapter>> {
    let mut found = BTreeMap::<u16, (Option<Duration>, String)>::new();
    for (step, (name, value)) in comments.enumerate() {
        cancel.check_step(step)?;
        let Some((number, is_name)) = chapter_number(&name) else {
            continue;
        };
        let entry = found.entry(number).or_default();
        let text = from_utf8_or_latin1(value);
        if is_name {
            entry.1 = text;
        } else {
            entry.0 = time_of(&text);
        }
    }
    let mut chapters: Vec<_> = found
        .into_values()
        .filter_map(|(start, title)| {
            Some(Chapter {
                start: start?,
                end: None,
                title,
            })
        })
        .collect();
    chapters.sort_by_key(|chapter| chapter.start);
    Ok(chapters)
}

/// The number in the name of a comment, and whether that comment holds the title.
fn chapter_number(name: &str) -> Option<(u16, bool)> {
    let (start, rest) = name.split_at_checked(COMMENT.len())?;
    let (digits, end) = rest.split_at_checked(COMMENT_DIGITS)?;
    let is_name = end.eq_ignore_ascii_case(COMMENT_NAME);
    let is_chapter = start.eq_ignore_ascii_case(COMMENT)
        && digits.bytes().all(|digit| digit.is_ascii_digit())
        && (is_name || end.is_empty());
    is_chapter.then(|| Some((digits.parse().ok()?, is_name))).flatten()
}

/// `HH:MM:SS.mmm`, where the fraction may be missing or have any length.
fn time_of(text: &str) -> Option<Duration> {
    const FRACTION_DIGITS: usize = 9;
    let (whole, fraction) = text.trim().split_once('.').unwrap_or((text.trim(), ""));
    let mut seconds = 0_u64;
    for part in whole.split(':') {
        seconds = seconds.checked_mul(60)?.checked_add(part.parse().ok()?)?;
    }
    let mut nanoseconds = 0;
    let digits = fraction.bytes().chain(std::iter::repeat(b'0'));
    for digit in digits.take(FRACTION_DIGITS) {
        nanoseconds = nanoseconds * 10 + char::from(digit).to_digit(10)?;
    }
    Some(Duration::new(seconds, nanoseconds))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_chapters_are_read_again() {
        let chapter = |milliseconds, title: String| Chapter {
            start: Duration::from_millis(milliseconds),
            end: None,
            title,
        };
        let mut chapters = vec![
            chapter(0, "one".to_owned()),
            chapter(3_723_004, "\u{17c}".to_owned()),
            chapter(360_000_000, String::new()),
        ];
        let cancel = Cancel::default();
        let comments = to_comments(&chapters).unwrap();
        assert_eq!(comments[2], "CHAPTER002=01:02:03.004");
        let pairs = comments.iter().map(|comment| {
            let (name, value) = comment.split_once('=').unwrap();
            assert!(is_of_chapter(name));
            (name.to_owned(), value.as_bytes())
        });
        assert_eq!(of_comments(pairs, &cancel).unwrap(), chapters);
        assert_eq!(of_nero(&to_nero(&chapters).unwrap(), &cancel).unwrap(), chapters);

        chapters[2].title = format!("a{}", "\u{17c}".repeat(200));
        let found = of_nero(&to_nero(&chapters).unwrap(), &cancel).unwrap();
        assert_eq!(found[2].title, format!("a{}", "\u{17c}".repeat(127)));
        let many = vec![chapter(0, String::new()); 1000];
        assert!(to_nero(&many).is_err() && to_comments(&many).is_err());
        assert!(
            !["CHAPTER", "CHAPTERS", "CHAPTER1", "TITLE"]
                .into_iter()
                .any(is_of_chapter)
        );
    }

    #[test]
    fn boxes_of_nero_are_read_as_far_as_they_go() {
        let body = b"\x01\0\0\0\0\0\0\0\x02\0\0\0\0\0\0\0\0\x05First\0\0\0\0\0\x2d\xc6\xc0\x0bSecond part";
        let read = |body: &[u8]| of_nero(body, &Cancel::default()).unwrap();
        let found = read(body);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].start, &*found[0].title), (Duration::ZERO, "First"));
        assert_eq!(
            (found[1].start, &*found[1].title),
            (Duration::from_millis(300), "Second part")
        );
        assert_eq!(read(&body[..body.len() - 1]).len(), 1);
        assert!(read(&body[..8]).is_empty());
        assert!(read(b"").is_empty());
    }

    #[test]
    fn comments_with_the_same_number_belong_together() {
        let comments = [
            ("CHAPTER002NAME", "two"),
            ("chapter002", "00:01:02.5"),
            ("CHAPTER001", "00:00:00.000"),
            ("CHAPTER003NAME", "without a time"),
            ("CHAPTER004", "soon"),
            ("CHAPTERS", "9"),
            ("CHAPTER+05", "00:00:00"),
        ];
        let comments = comments.map(|(name, value)| (name.to_owned(), value.as_bytes()));
        let found = of_comments(comments.into_iter(), &Cancel::default()).unwrap();
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].start, &*found[0].title), (Duration::ZERO, ""));
        assert_eq!(
            (found[1].start, &*found[1].title),
            (Duration::from_millis(62_500), "two")
        );
    }
}
