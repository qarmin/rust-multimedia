//! `WavPack`, versions 4 and 5: blocks of sound for one or two channels. Those for the same time follow each other and are one packet.

#[cfg(feature = "repair")]
mod writer;

use std::ops::Range;

#[cfg(feature = "repair")]
pub(crate) use self::writer::WavPackWriter;
use super::{
    ContainerFormat, foreign_tags,
    listed::{Entry, ListedDemuxer},
    lost_start::SEARCHED_BYTES,
};
use crate::{
    codecs::wavpack::{self, Block, MAGIC, PartKind, Parts, flag},
    control::Stage,
    error::{Error, Result},
    input::Input,
    media::{Codec, TimeBase, Track},
    problem::{Problem, Problems},
    samples::Channels,
};

/// What only the parts inside of the first block tell.
#[derive(Debug, Default)]
struct Details {
    sample_rate: Option<u32>,
    speakers: Option<u32>,
    has_sound: bool,
    has_correction: bool,
}

impl Details {
    fn read(data: &[u8]) -> Self {
        let mut details = Self::default();
        for (kind, body) in Parts::new(data).map_while(Result::ok) {
            let number = |bytes: &[u8]| {
                bytes
                    .iter()
                    .rev()
                    .fold(0_u32, |number, &byte| number << 8 | u32::from(byte))
            };
            match (kind, body) {
                // For more channels the numbers of channels and blocks have 12 bits each, and the mask has 3 or 4 bytes.
                (PartKind::Channels, [_, _, _, mask @ ..]) if matches!(mask.len(), 3 | 4) => {
                    details.speakers = Some(number(mask));
                }
                // The number of channels, then the mask in as many bytes as it needs.
                (PartKind::Channels, [_, mask @ ..]) if (1..=4).contains(&mask.len()) => {
                    details.speakers = Some(number(mask));
                }
                (PartKind::SampleRate, [_, _, _, ..]) => details.sample_rate = Some(number(body)),
                (PartKind::Correction, _) => details.has_correction = true,
                (PartKind::Sound, _) => details.has_sound = true,
                _ => {}
            }
        }
        details
    }
}

/// The next place from `offset` on where a block may begin.
fn find_block(input: &mut Input<'_>, mut offset: u64, end: u64) -> Result<Option<u64>> {
    const WINDOW: usize = 1 << 16;
    while offset < end {
        let data = input.up_to(offset, WINDOW)?;
        for at in memchr::memmem::find_iter(data, &MAGIC) {
            let block = data.get(at..).unwrap_or_default();
            if block.len() < Block::HEADER_BYTES && at > 0 && data.len() == WINDOW {
                break;
            }
            if Block::parse(block).is_some() {
                return Ok(Some(offset + at as u64));
            }
        }
        // A header may lie across the end of the window.
        offset += (data.len().saturating_sub(Block::HEADER_BYTES)).max(1) as u64;
        if data.len() < WINDOW {
            break;
        }
    }
    Ok(None)
}

/// Looks for the first packet in a source whose start is lost. Another block or the end has to follow it.
#[cfg(feature = "repair")]
pub(crate) fn find_stream(input: &mut Input<'_>) -> Result<Option<u64>> {
    let end = input.size();
    let mut from = 0;
    while let Some(offset) = find_block(input, from, end)? {
        input.control().cancel.check()?;
        from = offset + 1;
        let Some(block) = Block::parse(input.up_to(offset, Block::HEADER_BYTES)?) else {
            continue;
        };
        let next = offset + u64::from(block.bytes);
        let is_followed = next == end || Block::parse(input.up_to(next, Block::HEADER_BYTES)?).is_some();
        if block.samples > 0 && block.has(flag::FIRST) && is_followed {
            return Ok(Some(offset));
        }
    }
    Ok(None)
}

/// The first packet of a file that begins in the middle of the sound. A file with the first block of all is a whole one behind something else, because nothing but blocks precedes it in its own.
pub(super) fn find_lost_start(input: &mut Input<'_>, start: u64) -> Result<Option<u64>> {
    /// Packets that follow each other are no chance.
    const CHAIN: usize = 3;
    let end = foreign_tags::trailing_start(input)?;
    // A block that is cut off is shorter than the longest one.
    let search_end = end.min(start.saturating_add(SEARCHED_BYTES));
    let Some(first) = find_block(input, start, search_end)? else {
        return Ok(None);
    };
    let (mut offset, mut time) = (first, None);
    let mut packets = 0;
    let mut begin = None;
    let mut has_rest = false;
    while offset < end && packets < CHAIN {
        let Some(block) = Block::parse(input.up_to(offset, Block::HEADER_BYTES)?) else {
            return Ok(None);
        };
        let next = offset + u64::from(block.bytes);
        if next > end {
            break;
        }
        let is_first = block.has(flag::FIRST);
        // The first blocks may be the rest of a packet with several ones.
        if packets == 0 && !is_first {
            has_rest = true;
        }
        if block.samples > 0 && is_first {
            if block.index == 0 || time.is_some_and(|time| time != block.index) {
                return Ok(None);
            }
            begin.get_or_insert(offset);
            time = Some(block.index + u64::from(block.samples));
            packets += 1;
        }
        offset = next;
    }
    let is_sure = packets == CHAIN || offset == end;
    Ok(begin.or(has_rest.then_some(first)).filter(|_| is_sure))
}

pub(crate) struct WavPackFile<'a> {
    pub(crate) demuxer: ListedDemuxer<'a>,
    /// Blocks without sound, which hold parts of the original file.
    pub(crate) others: Vec<Range<u64>>,
    /// Where the blocks end and tags may begin.
    pub(crate) end: u64,
}

/// The walk over all blocks.
#[derive(Default)]
struct Walk {
    entries: Vec<Entry>,
    problems: Problems,
    first: Option<(Block, u64)>,
    /// The packet that is not complete.
    open: Option<Entry>,
    channels: u16,
    /// Channels of the first packet.
    all_channels: u16,
    end_time: u64,
}

impl Walk {
    fn damage(&mut self, message: impl Into<String>, offset: u64) {
        let error = Error::damaged(message.into(), offset);
        self.problems.push(Problem::of_container(&error));
    }

    fn add(&mut self, block: Block, offset: u64) {
        let (first, _) = *self.first.get_or_insert((block, offset));
        if block.has(flag::FIRST) {
            if self.open.take().is_some() {
                self.damage("blocks for some channels are missing", offset);
            }
            let time = block.index.saturating_sub(first.index);
            if time < self.end_time {
                self.damage("a block has a time that was already there", offset);
                return;
            }
            if time > self.end_time {
                self.damage(format!("{} samples are missing", time - self.end_time), offset);
            }
            self.channels = 0;
            self.open = Some(Entry {
                offset,
                bytes: 0,
                time,
                duration: block.samples,
            });
        }
        let Some(entry) = &mut self.open else {
            if !block.has(flag::FIRST) {
                self.damage("a block belongs to no other", offset);
            }
            return;
        };
        self.channels = self.channels.saturating_add(block.channels());
        entry.bytes = ((offset - entry.offset) as u32).saturating_add(block.bytes);
        if block.has(flag::LAST) {
            self.end_time = entry.time + u64::from(entry.duration);
            self.entries.extend(self.open.take());
            if self.all_channels == 0 {
                self.all_channels = self.channels;
            }
        }
    }
}

impl<'a> WavPackFile<'a> {
    pub(crate) fn open(mut input: Input<'a>, start: u64) -> Result<Self> {
        let end = foreign_tags::trailing_start(&mut input)?.max(start);
        let limits = input.control().limits;
        let mut walk = Walk::default();
        let mut others = Vec::new();
        let mut offset = start;
        while offset < end {
            input.control().report_in(Stage::Opening, offset, end);
            let Some(block) = Block::parse(input.up_to(offset, Block::HEADER_BYTES)?) else {
                walk.damage("there is something else where a block has to begin", offset);
                match find_block(&mut input, offset + 1, end)? {
                    Some(next) => offset = next,
                    None => break,
                }
                continue;
            };
            if u64::from(block.bytes) > end - offset {
                let error = Error::truncated("the file ends in a block", end);
                walk.problems.push(Problem::of_container(&error));
                break;
            }
            if block.samples == 0 {
                let data = input.up_to(offset, block.bytes as usize)?;
                if let Err(fault) = wavpack::verify(&block, data) {
                    walk.damage(fault, offset);
                } else {
                    others.push(offset..offset + u64::from(block.bytes));
                }
            } else {
                walk.add(block, offset);
                if walk
                    .open
                    .is_some_and(|entry| entry.bytes as usize > limits.max_packet_bytes)
                {
                    return Err(Error::limit("the size of a packet", limits.max_packet_bytes));
                }
            }
            offset += u64::from(block.bytes);
        }
        let Some((first, first_offset)) = walk.first else {
            return Err(Error::damaged("there is no block with sound", start));
        };
        if walk.open.is_some() {
            walk.damage("blocks for some channels are missing", offset);
        }
        if first.has(flag::DSD) {
            return Err(Error::unsupported("WavPack with DSD"));
        }
        if walk.all_channels > limits.max_channels {
            return Err(Error::limit("the number of channels", limits.max_channels));
        }

        let data = input.exactly(first_offset, first.bytes as usize, "the first block")?;
        let details = Details::read(data);
        if details.has_correction && !details.has_sound {
            return Err(Error::unsupported(
                "a correction file of WavPack without the file it belongs to",
            ));
        }
        let told_rate = first.sample_rate();
        let Some(sample_rate) = told_rate.or(details.sample_rate).filter(|&rate| rate > 0) else {
            return Err(Error::unsupported("WavPack without a sample rate"));
        };
        let count = walk.all_channels.max(1);
        let channels = match details.speakers {
            Some(mask) if mask.count_ones() == u32::from(count) => Channels::with_mask(count, mask),
            _ => Channels::new(count),
        };
        // A part of a longer file still tells the length of the whole one.
        let told = first.total.filter(|_| first.index == 0);
        if let Some(told) = told
            && told > walk.end_time
            && !walk.problems.has_damage()
        {
            let message = format!("{} of {told} samples are missing", told - walk.end_time);
            walk.problems
                .push(Problem::of_container(&Error::truncated(message, end)));
        }
        let track = Track {
            id: 0,
            codec: Codec::WavPack,
            sample_rate,
            channels,
            sample_format: first.sample_format(),
            time_base: TimeBase::of_samples(sample_rate),
            samples: Some(told.unwrap_or(walk.end_time)),
            coded_bytes: Some(walk.entries.iter().map(|entry| u64::from(entry.bytes)).sum()),
            codec_config: Vec::new(),
        };
        let demuxer = ListedDemuxer {
            input,
            format: ContainerFormat::WavPack,
            tracks: [track],
            entries: walk.entries,
            // The decoder compares the checksums, so that damaged packets keep their length.
            verify: |_, _| Ok(()),
            next: 0,
            problems: walk.problems,
        };
        Ok(Self { demuxer, others, end })
    }
}
