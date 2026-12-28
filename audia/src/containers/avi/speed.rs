//! The speed of sound that a file of AVI does not tell.

use core::ops::Range;

use super::{
    layout::{UNIT_BYTES, UNITS, number_at, parts_of},
    walk::{NAME_BYTES, SOUND, STREAM_FORMAT, STREAM_HEADER},
};
use crate::containers::{
    riff::ChunkId,
    wav::{TAG_AAC, TAG_AC3, TAG_MP3, TAG_MPEG},
};

/// Tells how fast sound is played when its program had not written it yet, as `GStreamer` leaves compressed sound, with one frame in every chunk.
pub(super) fn add_speed(data: &mut [u8], stream: Range<usize>, (count, bytes): (u64, u64)) {
    const SCALE: usize = 20;
    const RATE: usize = 24;
    const SAMPLE_RATE: usize = 4;
    const BYTES_PER_SECOND: usize = 8;
    const BLOCK_BYTES: usize = 12;
    const LOWEST_FULL_RATE: u32 = 32_000;
    let parts = parts_of(data, stream.start + NAME_BYTES as usize..stream.end);
    let place_of = |wanted: ChunkId| Some(parts.iter().find(|(id, _)| *id == wanted)?.1.start);
    let Some((header, format)) = place_of(STREAM_HEADER).zip(place_of(STREAM_FORMAT)) else {
        return;
    };
    let is_sound = data.get(header..).is_some_and(|header| header.starts_with(&SOUND));
    let sample_rate = number_at(data, format + SAMPLE_RATE).unwrap_or(0);
    if !is_sound || sample_rate == 0 || number_at(data, header + RATE) != Some(0) {
        return;
    }
    let tag = data
        .get(format..)
        .and_then(<[u8]>::first_chunk)
        .map(|tag| u16::from_le_bytes(*tag));
    let samples: u16 = match tag {
        Some(TAG_MP3) if sample_rate < LOWEST_FULL_RATE => 576,
        Some(TAG_MPEG | TAG_MP3) => 1152,
        Some(TAG_AC3) => 1536,
        Some(TAG_AAC) => 1024,
        _ => return,
    };
    let per_second = bytes as f64 * f64::from(sample_rate) / (count.max(1) as f64 * f64::from(samples));
    let mut set = |place: usize, bytes: &[u8]| {
        if let Some(field) = data.get_mut(place..place + bytes.len()) {
            field.copy_from_slice(bytes);
        }
    };
    set(header + SCALE, &u32::from(samples).to_le_bytes());
    set(header + RATE, &sample_rate.to_le_bytes());
    set(header + UNITS, &u32::try_from(count).unwrap_or(u32::MAX).to_le_bytes());
    set(header + UNIT_BYTES, &[0; 4]);
    set(format + BYTES_PER_SECOND, &(per_second as u32).to_le_bytes());
    set(format + BLOCK_BYTES, &samples.to_le_bytes());
}
