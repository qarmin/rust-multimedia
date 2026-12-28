//! Puts packets into pages.

use super::page::{CHECKSUM, CONTINUED, FULL_SEGMENT, HEADER_BYTES, LAST, MARKER, MAX_SEGMENTS, NO_POSITION, checksum};
#[cfg(feature = "repair")]
use super::{Outline, codec::Timing};
#[cfg(feature = "repair")]
use crate::{
    codecs::flac::{StreamInfo, rewrite::without_totals},
    input::Input,
};
use crate::{error::Result, output::Output};

/// Writes the pages of one stream.
pub(crate) struct PageWriter {
    serial: u32,
    sequence: u32,
    segments: Vec<u8>,
    body: Vec<u8>,
    /// Position behind the last packet that ends in the page.
    position: Option<i64>,
    /// The page begins inside of a packet.
    is_continued: bool,
}

impl PageWriter {
    /// `sequence` is the number of the first page.
    pub(crate) const fn new(serial: u32, sequence: u32) -> Self {
        Self {
            serial,
            sequence,
            segments: Vec::new(),
            body: Vec::new(),
            position: None,
            is_continued: false,
        }
    }

    /// Appends a packet that ends at a position. Pages are written when they are full.
    pub(crate) fn add(&mut self, out: &mut Output<'_>, packet: &[u8], position: i64) -> Result<()> {
        let (full, rest) = packet.as_chunks::<{ FULL_SEGMENT as usize }>();
        for (index, segment) in full.iter().enumerate() {
            self.add_segment(out, segment, index > 0)?;
        }
        self.add_segment(out, rest, !full.is_empty())?;
        self.position = Some(position);
        Ok(())
    }

    fn add_segment(&mut self, out: &mut Output<'_>, segment: &[u8], is_inside: bool) -> Result<()> {
        if self.segments.len() == MAX_SEGMENTS {
            self.write(out, false)?;
            self.is_continued = is_inside;
        }
        self.segments.push(segment.len() as u8);
        self.body.extend_from_slice(segment);
        Ok(())
    }

    /// Whether there is something that no page holds yet.
    pub(crate) const fn has_packets(&self) -> bool {
        !self.segments.is_empty()
    }

    /// Ends the page.
    pub(crate) fn write(&mut self, out: &mut Output<'_>, is_last: bool) -> Result<()> {
        let flags = if self.is_continued { CONTINUED } else { 0 } | if is_last { LAST } else { 0 };
        let position = self.position.take().unwrap_or(NO_POSITION);
        let mut page = Vec::with_capacity(HEADER_BYTES + self.segments.len() + self.body.len());
        page.extend_from_slice(MARKER);
        page.extend([0, flags]);
        page.extend(position.to_le_bytes());
        page.extend(self.serial.to_le_bytes());
        page.extend(self.sequence.to_le_bytes());
        page.extend([0; 4]);
        page.push(self.segments.len() as u8);
        page.append(&mut self.segments);
        page.append(&mut self.body);
        set_checksum(&mut page);
        self.sequence = self.sequence.wrapping_add(1);
        self.is_continued = false;
        out.write(&page)
    }

    /// Number of the next page.
    #[cfg(feature = "tags")]
    pub(crate) const fn sequence(&self) -> u32 {
        self.sequence
    }

    /// Changes the end of the last packet, whose last samples are not to be played.
    pub(crate) fn trim(&mut self, samples: i64) {
        self.position = self.position.map(|position| position.saturating_sub(samples));
    }
}

/// Copies the pages in front of the sound. The MD5 and the length in the description of FLAC would be wrong, so they are taken out, which is told.
#[cfg(feature = "repair")]
pub(crate) fn copy_headers(input: &mut Input<'_>, outline: &Outline, out: &mut Output<'_>) -> Result<bool> {
    /// Of the first page, with one segment, and what precedes the description in its packet.
    const PAGE_AND_PACKET: usize = 28 + 17;
    const FIRST_PAGE: usize = PAGE_AND_PACKET + StreamInfo::BYTES;
    let start = outline.headers.start;
    let config = &outline.track.codec_config;
    let new = match outline.timing {
        Timing::Flac { .. } => without_totals(config).filter(|new| new != config),
        _ => None,
    };
    let Some(new) = new else {
        out.copy(input, outline.headers.clone())?;
        return Ok(false);
    };
    let mut page = input.exactly(start, FIRST_PAGE, "the first page")?.to_vec();
    if let Some(field) = page.get_mut(PAGE_AND_PACKET..) {
        field.copy_from_slice(&new);
    }
    set_checksum(&mut page);
    out.write(&page)?;
    out.copy(input, start + FIRST_PAGE as u64..outline.headers.end)?;
    Ok(true)
}

/// Gives a changed page a right checksum.
pub(crate) fn set_checksum(page: &mut [u8]) {
    if let Some(field) = page.get_mut(CHECKSUM) {
        field.fill(0);
    }
    let checksum = checksum(0, page).to_le_bytes();
    if let Some(field) = page.get_mut(CHECKSUM) {
        field.copy_from_slice(&checksum);
    }
}
