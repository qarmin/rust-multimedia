//! Finding the page of a position.

use core::ops::Range;

use super::{
    link::{Stream, page_behind},
    page::{self, Page},
};
use crate::{
    containers::{foreign_tags, lost_start::SEARCHED_BYTES},
    error::Result,
    input::Input,
};

/// The last page from which everything from a position on can be decoded, `None` when that is the first one.
pub(super) fn find_page(
    input: &mut Input<'_>,
    pages: Range<u64>,
    stream: &Stream,
    target: i64,
) -> Result<Option<Page>> {
    /// Distance from which on it is cheaper to read on.
    const NEAR: u64 = 1 << 17;
    let is_wanted = |page: &Page| page.serial == stream.serial && page.position.is_some();
    // The start of the first packet may be missing, and the one behind it needs it.
    let target = target.saturating_sub(stream.timing.longest_packet());
    let mut near = pages.clone();
    // In a stream without a known end nothing can be halved.
    let is_endless = pages.end == u64::MAX;
    while !is_endless && near.end - near.start > NEAR {
        let middle = near.start + (near.end - near.start) / 2;
        let mut next = page::find(input, middle..near.end)?;
        while let Some(page) = next.filter(|page| !is_wanted(page)) {
            next = page_behind(input, &page, near.end)?;
        }
        match next {
            Some(page) if page.position.is_some_and(|position| position <= target) => near.start = page.offset,
            _ => near.end = middle,
        }
    }
    let mut best = None;
    let mut next = page::find(input, near.start..pages.end)?;
    while let Some(page) = next {
        if is_endless && page.is_first() {
            break;
        }
        if is_wanted(&page) {
            if page.position.is_none_or(|position| position > target) {
                break;
            }
            // A single packet that began earlier would leave nothing to start with.
            let ends = page.pieces().filter(|piece| piece.is_end).count();
            if ends > usize::from(page.is_continued()) {
                best = Some(page);
            }
        }
        next = page_behind(input, &page, pages.end)?;
    }
    Ok(best.filter(|page| page.offset > pages.start))
}

/// The first whole page of a file that begins inside of a stream. A page with the start of one belongs to a whole file.
pub(in crate::containers) fn find_lost_start(input: &mut Input<'_>, start: u64) -> Result<Option<u64>> {
    let end = foreign_tags::trailing_start(input)?;
    let Some(first) = page::find(input, start..end.min(start.saturating_add(SEARCHED_BYTES)))? else {
        return Ok(None);
    };
    let is_followed = first.end() >= end || page::read(input, first.end())?.is_some();
    Ok((is_followed && !first.is_first()).then_some(first.offset))
}
