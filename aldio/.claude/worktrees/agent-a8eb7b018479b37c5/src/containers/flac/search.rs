//! Finds the frames of a stream whose start is lost.

use super::frames::{self, Cutter, Expectation, Numbering};
use crate::{
    codecs::flac::FrameHeader,
    containers::{foreign_tags, lost_start::SEARCHED_BYTES},
    error::Result,
    input::Input,
};

/// Frames that follow each other are no chance.
const CHAIN: usize = 3;
/// Bytes inside of a frame look like a header far less often than this.
const MOST_CANDIDATES: usize = 32;
/// What the header and the checksums of a frame without compression add to its samples.
const MOST_OVERHEAD: u64 = 1 << 10;
/// Samples of the longest frames that usual encoders write, up to 48 kHz and above.
const LONGEST_USUAL_BLOCK: u16 = 4608;
const LONGEST_FAST_BLOCK: u16 = 16384;

fn expectation(header: &FrameHeader) -> Option<Expectation> {
    Some(Expectation {
        format: header.format(None)?,
        numbering: Numbering {
            counts_samples: header.counts_samples,
            step: u64::from(header.block_size),
        },
        total: None,
    })
}

/// The first whole frame, wherever it is.
#[cfg(feature = "repair")]
pub(crate) fn find_stream(input: &mut Input<'_>) -> Result<Option<u64>> {
    let end = input.size();
    let mut cutter = Cutter::default();
    let mut from = 0;
    while let Some((offset, header)) = frames::find(input, from, end, |header| header.format(None).is_some())? {
        from = offset + 1;
        if let Some(expected) = expectation(&header)
            && cutter.is_whole(input, (offset, end), &header, &expected)?
        {
            return Ok(Some(offset));
        }
    }
    Ok(None)
}

/// Whether whole frames with rising numbers follow each other from here on. Fewer are enough when they end with the file.
fn is_chain(input: &mut Input<'_>, mut offset: u64, first: FrameHeader, end: u64) -> Result<bool> {
    let Some(expected) = expectation(&first) else {
        return Ok(false);
    };
    let mut cutter = Cutter::default();
    let mut header = first;
    for count in 1..=CHAIN {
        if !cutter.is_whole(input, (offset, end), &header, &expected)? {
            return Ok(false);
        }
        offset += cutter.frame_bytes(input, (offset, end), &header, &expected)? as u64;
        if offset == end {
            return Ok(true);
        }
        let next = FrameHeader::parse(input.up_to(offset, FrameHeader::MAX_BYTES)?);
        match next.filter(|next| next.number > header.number && expected.fits(next)) {
            Some(next) => header = next,
            None => return Ok(count == CHAIN),
        }
    }
    Ok(true)
}

/// The first frame of a file that begins in the middle of a stream or in its description. The frames have to begin where the longest one that is cut off could end, unless the first one is there.
pub(crate) fn find_lost_start(input: &mut Input<'_>, start: u64) -> Result<Option<u64>> {
    let end = foreign_tags::trailing_start(input)?;
    let search_end = end.min(start.saturating_add(SEARCHED_BYTES));
    let mut from = start;
    for _ in 0..MOST_CANDIDATES {
        let found = frames::find(input, from, search_end, |header| header.format(None).is_some())?;
        let Some((offset, header)) = found else {
            break;
        };
        from = offset + 1;
        if !is_chain(input, offset, header, end)? {
            continue;
        }
        let Some(Expectation { format, .. }) = expectation(&header) else {
            continue;
        };
        // The last frame of a file is shorter than the one in front of it.
        let usual = if format.sample_rate > 48_000 {
            LONGEST_FAST_BLOCK
        } else {
            LONGEST_USUAL_BLOCK
        };
        let samples = u64::from(header.block_size.max(usual)) * u64::from(format.channels);
        let longest = samples * u64::from(format.bits.div_ceil(8)) + MOST_OVERHEAD;
        let is_near = header.number == 0 || offset - start <= longest;
        return Ok(is_near.then_some(offset));
    }
    Ok(None)
}
