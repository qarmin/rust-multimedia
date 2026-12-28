//! Chapters as an edition holds them.

use std::time::Duration;

use super::list::{number_of, pieces, text_of};
use crate::{
    containers::matroska::{
        encode::{element, uint},
        ids::tag::{
            CHAPTER, CHAPTER_DISPLAY, CHAPTER_END, CHAPTER_HIDDEN, CHAPTER_ID, CHAPTER_LANGUAGE, CHAPTER_START,
            CHAPTER_TITLE, EDITION,
        },
    },
    control::Cancel,
    error::Result,
    tags::{
        Chapter,
        data::{MAX_TEXT, Shared},
    },
};

/// Books have parts, chapters and sections; more than this comes from damage.
pub(super) const MAX_CHAPTER_DEPTH: u32 = 16;
const UNKNOWN_LANGUAGE: &[u8] = b"und";

/// One edition with all chapters.
pub(super) fn render_edition(chapters: &[Chapter]) -> Vec<u8> {
    let nanoseconds = |time: Duration| u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
    let mut edition = Vec::new();
    for (chapter, number) in chapters.iter().zip(1..) {
        let display = [
            element(CHAPTER_TITLE, chapter.title.as_bytes()),
            element(CHAPTER_LANGUAGE, UNKNOWN_LANGUAGE),
        ];
        let mut body = uint(CHAPTER_ID, number);
        body.extend(uint(CHAPTER_START, nanoseconds(chapter.start)));
        if let Some(end) = chapter.end {
            body.extend(uint(CHAPTER_END, nanoseconds(end)));
        }
        body.extend(element(CHAPTER_DISPLAY, &display.concat()));
        edition.extend(element(CHAPTER, &body));
    }
    element(EDITION, &edition)
}

/// Every chapter is followed by those inside of it, which are shown even when it is hidden itself.
pub(super) fn add_chapters_of(
    body: &Shared,
    offset: u64,
    depth_left: u32,
    chapters: &mut Vec<Chapter>,
    cancel: &Cancel,
) -> Result<()> {
    let Some(depth_left) = depth_left.checked_sub(1) else {
        return Ok(());
    };
    for piece in pieces(body, offset, cancel)? {
        if piece.id == CHAPTER {
            chapters.extend(parse_chapter(&piece.body, offset, cancel)?);
            add_chapters_of(&piece.body, offset, depth_left, chapters, cancel)?;
        }
    }
    Ok(())
}

/// `None` for a chapter that is not meant to be shown.
fn parse_chapter(body: &Shared, offset: u64, cancel: &Cancel) -> Result<Option<Chapter>> {
    let fields = pieces(body, offset, cancel)?;
    let field = |id| fields.iter().find(|field| field.id == id);
    if field(CHAPTER_HIDDEN).is_some_and(|hidden| number_of(hidden) != 0) {
        return Ok(None);
    }
    let start = field(CHAPTER_START).map_or(0, number_of);
    let end = field(CHAPTER_END).map(number_of).filter(|&end| end > start);
    let title = match field(CHAPTER_DISPLAY) {
        Some(display) => {
            let texts = pieces(&display.body, offset, cancel)?;
            let title = texts.iter().find(|text| text.id == CHAPTER_TITLE);
            title.filter(|title| title.body.bytes().len() <= MAX_TEXT).map(text_of)
        }
        None => None,
    };
    Ok(Some(Chapter {
        start: Duration::from_nanos(start),
        end: end.map(Duration::from_nanos),
        title: title.unwrap_or_default(),
    }))
}
