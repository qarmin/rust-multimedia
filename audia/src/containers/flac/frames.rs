//! Finds frames, which carry no length: the next header and the checksum at the end tell where one ends.

use memchr::memchr;

use crate::{
    codecs::flac::{FrameDecoder, FrameHeader, StreamFormat},
    crc::Crc16,
    error::Result,
    input::Input,
    samples::AudioBuffer,
};

const SEARCH_BYTES: usize = 1 << 16;
const FIRST_WINDOW: usize = 1 << 14;
/// Frames are never much longer than their samples without compression; only the search in damaged files comes that far.
const MAX_EXPANSION: usize = 2;
const MAX_OVERHEAD: usize = 1 << 14;
/// Bytes that look like a header are this rare inside of real frames; without a bound a file made of headers would be read again for each of them.
const MAX_HEADERS_IN_FRAME: u32 = 64;
/// Below this distance walking from frame to frame takes over from halving.
const WALK_BYTES: u64 = 1 << 17;

/// Order of the frames of a stream.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Numbering {
    /// The strategy bit of all frames.
    pub(super) counts_samples: bool,
    /// Samples per number: the length of a frame, or 1 when the numbers are those of samples.
    pub(super) step: u64,
}

impl Numbering {
    /// The number that a frame has whose first sample is `sample`, `None` when only another place can have a number.
    #[cfg(feature = "repair")]
    pub(crate) fn number_of(self, sample: u64) -> Option<u64> {
        if self.counts_samples {
            return Some(sample);
        }
        sample.is_multiple_of(self.step).then(|| sample / self.step)
    }

    /// How long a frame has to be, unless it is the last one; `None` when lengths may change.
    #[cfg(feature = "repair")]
    pub(crate) fn block(self) -> Option<u16> {
        let is_fixed = !self.counts_samples && self.step > 1;
        is_fixed.then(|| u16::try_from(self.step).unwrap_or(u16::MAX))
    }

    /// Number of the first sample of a frame.
    pub(crate) const fn sample(self, header: &FrameHeader) -> u64 {
        if header.counts_samples {
            header.number
        } else {
            header.number.saturating_mul(self.step)
        }
    }
}

/// What tells a real header from bytes that look like one.
#[derive(Debug, Clone, Copy)]
pub(super) struct Expectation {
    pub(super) format: StreamFormat,
    pub(super) numbering: Numbering,
    /// Samples of the whole stream, where known.
    pub(super) total: Option<u64>,
}

impl Expectation {
    pub(super) fn fits(&self, header: &FrameHeader) -> bool {
        header.counts_samples == self.numbering.counts_samples
            && header.format(Some(self.format)) == Some(self.format)
            && self.total.is_none_or(|total| self.numbering.sample(header) < total)
    }
}

/// The first header in `data` at or after `from`. The second value is where to go on when more data is there: headers are only refused when they are complete.
fn next_header(data: &[u8], mut from: usize, is_all: bool) -> (Option<(usize, FrameHeader)>, usize) {
    while let Some(distance) = memchr(FrameHeader::SYNC[0], data.get(from..).unwrap_or_default()) {
        let position = from + distance;
        let rest = data.get(position..).unwrap_or_default();
        if !is_all && rest.len() < FrameHeader::MAX_BYTES {
            return (None, position);
        }
        from = position + 1;
        if let Some(header) = FrameHeader::parse(rest) {
            return (Some((position, header)), from);
        }
    }
    (None, data.len())
}

/// Looks for the first accepted header that starts in `from..to`.
pub(super) fn find(
    input: &mut Input<'_>,
    mut from: u64,
    to: u64,
    accept: impl Fn(&FrameHeader) -> bool,
) -> Result<Option<(u64, FrameHeader)>> {
    while from < to {
        let data = input.up_to(from, SEARCH_BYTES)?;
        let is_all = data.len() < SEARCH_BYTES;
        let mut position = 0;
        loop {
            let (found, next) = next_header(data, position, is_all);
            position = next;
            match found {
                Some((at, _)) if from + at as u64 >= to => return Ok(None),
                Some((at, header)) if accept(&header) => return Ok(Some((from + at as u64, header))),
                Some(_) => {}
                None => break,
            }
        }
        if is_all {
            break;
        }
        from += position as u64;
    }
    Ok(None)
}

/// Finds the last fitting frame of `from..to` that starts at or before a sample, `from` when there is none.
pub(super) fn find_sample(
    input: &mut Input<'_>,
    (from, to): (u64, u64),
    sample: u64,
    expected: &Expectation,
) -> Result<u64> {
    let is_before = |header: &FrameHeader| expected.numbering.sample(header) <= sample;
    let (mut low, mut high) = (from, to);
    // In a stream without a known end nothing can be halved, and one that ends in its headers has nothing behind them.
    while to < u64::MAX && high.saturating_sub(low) > WALK_BYTES {
        let middle = low + (high - low) / 2;
        match find(input, middle, high, |header| expected.fits(header))? {
            Some((offset, header)) if is_before(&header) => low = offset,
            _ => high = middle,
        }
    }
    let mut last = low;
    let mut next = low;
    while let Some((offset, header)) = find(input, next, high, |header| expected.fits(header))? {
        if !is_before(&header) {
            break;
        }
        last = offset;
        next = offset + header.bytes as u64;
    }
    Ok(last)
}

/// Cuts frames out of the stream.
#[derive(Debug)]
pub(super) struct Cutter {
    /// Bytes to look at first, a little more than the last frame had.
    window: usize,
    frames: FrameDecoder,
    scratch: AudioBuffer,
}

impl Default for Cutter {
    fn default() -> Self {
        Self {
            window: FIRST_WINDOW,
            frames: FrameDecoder::default(),
            scratch: AudioBuffer::default(),
        }
    }
}

impl Cutter {
    /// Length of the frame at `start`; `end` is where the sound of the file ends.
    ///
    /// A frame whose checksum is right ends there. Otherwise it is damaged, or something else follows it, and decoding it tells which; a damaged one reaches to the next header that fits.
    pub(super) fn frame_bytes(
        &mut self,
        input: &mut Input<'_>,
        (start, end): (u64, u64),
        header: &FrameHeader,
        expected: &Expectation,
    ) -> Result<usize> {
        let bits = usize::from(expected.format.bits) + 1;
        let plain = usize::from(header.block_size) * usize::from(expected.format.channels) * bits / 8;
        let limit = (plain * MAX_EXPANSION + MAX_OVERHEAD).min(input.control().limits.max_packet_bytes);
        let mut room = (end - start).min(limit as u64) as usize;

        let mut crc = Crc16::default();
        let mut crc_end = 0;
        let mut position = header.bytes;
        let mut len = self.window.min(room);
        let mut following = None;
        let mut headers = 0;
        'search: loop {
            let data = input.up_to(start, len)?;
            if data.len() < len {
                // The end of a stream that did not tell its length.
                (room, len) = (data.len(), data.len());
            }
            loop {
                let (found, next) = next_header(data, position, len == room);
                position = next;
                let Some((at, next_header)) = found else {
                    break;
                };
                crc.update(data.get(crc_end..at).unwrap_or_default());
                crc_end = at;
                if crc.is_zero() {
                    self.window = at + at / 4 + FrameHeader::MAX_BYTES;
                    return Ok(at);
                }
                if following.is_none() && is_later(header, &next_header, expected) {
                    following = Some(at);
                }
                headers += 1;
                if is_successor(header, &next_header, expected) {
                    following = Some(at);
                    break 'search;
                }
                if headers >= MAX_HEADERS_IN_FRAME {
                    break 'search;
                }
            }
            if len == room {
                break;
            }
            len = (len * 2).min(room);
        }

        let len = following.unwrap_or(room);
        let data = input.exactly(start, len, "a frame")?;
        let measured = self.frames.decode(data, Some(expected.format), None, &mut self.scratch);
        Ok(measured.unwrap_or(len))
    }
}

impl Cutter {
    /// Whether a frame starts at `start` that has the right checksum.
    pub(super) fn is_whole(
        &mut self,
        input: &mut Input<'_>,
        place: (u64, u64),
        header: &FrameHeader,
        expected: &Expectation,
    ) -> Result<bool> {
        let len = self.frame_bytes(input, place, header, expected)?;
        let data = input.exactly(place.0, len, "a frame")?;
        Ok(Crc16::of(data).is_zero())
    }
}

fn is_later(header: &FrameHeader, next: &FrameHeader, expected: &Expectation) -> bool {
    next.number > header.number && expected.fits(next)
}

fn is_successor(header: &FrameHeader, next: &FrameHeader, expected: &Expectation) -> bool {
    let sample = expected.numbering.sample(header) + u64::from(header.block_size);
    expected.numbering.sample(next) == sample && expected.fits(next)
}
