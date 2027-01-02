//! What is left of the chunks of a WAV file whose start is lost.

use alloc::vec::Vec;
use core::ops::Range;

use memchr::memmem;

use super::{header, reader};
use crate::{
    containers::{
        blocks::BlockFormat,
        riff::{Chunk, Chunks, UNKNOWN_SIZE, is_plausible_id},
    },
    error::Result,
    input::Input,
    media::{Codec, Endian, PcmLayout},
    problem::Problems,
};

/// How far the chunks in front of the sound are looked for.
const SEARCHED_BYTES: usize = 1 << 20;
const CHUNKS: Chunks = Chunks::Riff(Endian::Little);
const HEADER_BYTES: u64 = 8;
const MOST_CHUNKS: usize = 64;
const BITS_PER_BYTE: u16 = 8;
const MOST_CHANNELS: u16 = 64;
const SAMPLE_RATES: Range<u32> = 1000..1_000_001;
/// Those that a damaged header is believed to tell.
const USUAL_RATES: [u32; 13] = [
    8000, 11_025, 12_000, 16_000, 22_050, 24_000, 32_000, 44_100, 48_000, 88_200, 96_000, 176_400, 192_000,
];
/// Places in files whose description stands at the front, as nearly everywhere.
const RATE_PLACE: u64 = 24;
/// Bytes from the front to the sound when nothing but the description is in front of it.
pub(crate) const SHORTEST_HEADER_BYTES: u64 = 44;

/// The chunk with the description of the sound.
pub(crate) struct Description {
    /// Together with its header.
    pub(crate) place: Range<u64>,
    /// `None` for other codecs than PCM.
    pub(crate) layout: Option<PcmLayout>,
    pub(crate) channels: u16,
    pub(crate) sample_rate: u32,
    /// Where the sound is, when the chunks behind the description lead to it.
    pub(crate) sound: Option<Range<u64>>,
}

impl Description {
    pub(crate) const fn body(&self) -> Range<u64> {
        self.place.start + HEADER_BYTES..self.place.end
    }
}

/// Numbers of a description whose chunk is damaged.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Fields {
    /// Bytes of one sample and the number of channels.
    pub(crate) frame: Option<(u16, u16)>,
    pub(crate) sample_rate: Option<u32>,
}

/// Whether the chunks in front of the sound cannot be read.
pub(crate) fn is_headless(input: &mut Input<'_>, start: u64) -> Result<bool> {
    match reader::read(input, start, &mut Problems::default()) {
        Err(error) if error.is_damage() => Ok(true),
        Err(error) => Err(error),
        Ok(_) => Ok(false),
    }
}

fn places_of(input: &mut Input<'_>, start: u64, id: [u8; 4]) -> Result<Vec<u64>> {
    let data = input.up_to(start, SEARCHED_BYTES)?;
    Ok(memmem::find_iter(data, &id).map(|place| start + place as u64).collect())
}

/// The part of a chunk that the file has, together with the padding.
fn end_in_file(input: &Input<'_>, chunk: Chunk) -> u64 {
    chunk.end().min(input.size())
}

pub(crate) fn find_description(input: &mut Input<'_>, start: u64) -> Result<Option<Description>> {
    for place in places_of(input, start, reader::FORMAT)? {
        let Some(chunk) = CHUNKS.read(input, place)? else {
            continue;
        };
        if chunk.end() > input.size() {
            continue;
        }
        let Ok(format) = reader::read_format(input, CHUNKS, chunk) else {
            continue;
        };
        if !SAMPLE_RATES.contains(&format.sample_rate) {
            continue;
        }
        let sound = sound_behind(input, chunk)?;
        return Ok(Some(Description {
            place: place..(chunk.end() + chunk.size % CHUNKS.alignment()).min(input.size()),
            layout: layout_of(&format),
            channels: format.channels.count(),
            sample_rate: format.sample_rate,
            sound,
        }));
    }
    Ok(None)
}

const fn layout_of(format: &BlockFormat) -> Option<PcmLayout> {
    match format.codec {
        Codec::Pcm(layout) => Some(layout),
        _ => None,
    }
}

fn sound_behind(input: &mut Input<'_>, description: Chunk) -> Result<Option<Range<u64>>> {
    let mut chunk = description;
    for _ in 0..MOST_CHUNKS {
        match CHUNKS.next(input, chunk)? {
            Some(next) if next.id == reader::DATA => {
                // A size that was never written is no reason to lose the sound.
                let end = if next.size == 0 { UNKNOWN_SIZE } else { next.end() };
                return Ok(Some(next.start..end.min(input.size())));
            }
            Some(next) if is_plausible_id(next.id) => chunk = next,
            _ => break,
        }
    }
    Ok(None)
}

/// The sound, when the chunk with it is whole and nothing but whole chunks follow.
pub(crate) fn find_sound(input: &mut Input<'_>, start: u64) -> Result<Option<Range<u64>>> {
    for place in places_of(input, start, reader::DATA)? {
        let Some(sound) = CHUNKS.read(input, place)?.filter(|chunk| chunk.size > 0) else {
            continue;
        };
        if ends_file(input, sound)? {
            return Ok(Some(sound.start..end_in_file(input, sound)));
        }
    }
    Ok(None)
}

fn ends_file(input: &mut Input<'_>, mut chunk: Chunk) -> Result<bool> {
    let size = input.size();
    for _ in 0..MOST_CHUNKS {
        let end = chunk.end();
        if end == size || end.checked_add(chunk.size % CHUNKS.alignment()) == Some(size) {
            return Ok(true);
        }
        match CHUNKS.next(input, chunk)? {
            Some(next) if is_plausible_id(next.id) => chunk = next,
            _ => break,
        }
    }
    Ok(false)
}

/// Where the chunks behind the sound begin, when there are any: from one of them to the next they lead exactly to the end.
pub(crate) fn find_tail(input: &mut Input<'_>, start: u64) -> Result<Option<u64>> {
    const PIECE_BYTES: usize = 1 << 16;
    let size = input.size();
    let mut from = size.saturating_sub(SEARCHED_BYTES as u64).max(start);
    while from < size {
        let data = input.up_to(from, PIECE_BYTES + HEADER_BYTES as usize)?;
        let headers = data.array_windows::<{ HEADER_BYTES as usize }>().enumerate();
        let places: Vec<Chunk> = headers
            .take(PIECE_BYTES)
            .filter_map(|(index, &[a, b, c, d, bytes @ ..])| {
                let chunk = Chunk {
                    id: [a, b, c, d],
                    start: from + index as u64 + HEADER_BYTES,
                    size: u32::from_le_bytes(bytes).into(),
                };
                (is_plausible_id(chunk.id) && chunk.end() <= size).then_some(chunk)
            })
            .collect();
        for chunk in places {
            if ends_file(input, chunk)? {
                return Ok(Some(chunk.start - HEADER_BYTES));
            }
        }
        from += PIECE_BYTES as u64;
    }
    Ok(None)
}

/// What is left of the description at its usual place.
pub(crate) fn read_fields(input: &mut Input<'_>, start: u64) -> Result<Fields> {
    let data = input.up_to(start + RATE_PLACE, 12)?;
    let Some(&[r0, r1, r2, r3, s0, s1, s2, s3, a0, a1, b0, b1]) = data.first_chunk() else {
        return Ok(Fields::default());
    };
    let (align, bits) = (u16::from_le_bytes([a0, a1]), u16::from_le_bytes([b0, b1]));
    let sample_bytes = bits / BITS_PER_BYTE;
    let frame = (matches!(bits, 8 | 16 | 24 | 32 | 64) && align.is_multiple_of(sample_bytes))
        .then(|| (sample_bytes, align / sample_bytes))
        .filter(|(_, channels)| (1..=MOST_CHANNELS).contains(channels));
    let told = u32::from_le_bytes([r0, r1, r2, r3]);
    let per_second = u32::from_le_bytes([s0, s1, s2, s3]);
    let from_bytes = frame.map_or(0, |_| per_second / u32::from(align.max(1)));
    let sample_rate = [told, from_bytes].into_iter().find(|rate| USUAL_RATES.contains(rate));
    Ok(Fields { frame, sample_rate })
}

/// The body of a description with nothing but the usual fields.
pub(crate) fn describe(layout: PcmLayout, channels: u16, sample_rate: u32) -> Vec<u8> {
    header::plain(layout, channels, sample_rate)
}
