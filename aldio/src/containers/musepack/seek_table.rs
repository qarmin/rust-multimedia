//! The table of version 8 with the places of its packets, without which players walk through the whole file to reach a time.

use alloc::vec::Vec;

use super::stream::packet_header;
use crate::{bits::BitWriter, codecs::musepack::header::number, error::Result, output::Output};

/// Tells how far behind its own start the table is, in front of the sound.
pub(super) const POINTER: [u8; 2] = *b"SO";
pub(super) const TABLE: [u8; 2] = *b"ST";
/// The longest number, so that every distance fits without moving the sound. What is left of it stays zero.
const POINTER_BYTES: usize = 9;
/// Between two places in the table, as the encoder of the authors does it.
const FRAMES_APART: u64 = 128;
/// The distance is told as a power of two in 4 bits.
const MOST_DISTANCE: u32 = 15;
const DISTANCE_BITS: u32 = 4;
/// Bits of a code behind its unary part.
const LOW_BITS: u32 = 12;
/// libmpcdec refuses a whole file when its table is longer than 60 KiB.
const MOST_BYTES: usize = 1 << 15;

pub(crate) struct SeekTable {
    /// All places count from the magic of the new file.
    magic: u64,
    pointer: u64,
    packet_frames: u64,
    places: Vec<u64>,
}

impl SeekTable {
    /// Writes the pointer, which has to stand in front of the sound. `magic` is the place where the new stream begins.
    pub(crate) fn begin(out: &mut Output<'_>, magic: u64, packet_frames: u64) -> Result<Self> {
        let pointer = out.position()?;
        out.write(&render_pointer(0))?;
        Ok(Self {
            magic,
            pointer,
            packet_frames,
            places: Vec::new(),
        })
    }

    /// Tells that a packet with sound is written next.
    pub(crate) fn add_packet(&mut self, out: &mut Output<'_>) -> Result<()> {
        self.places.push(out.position()? - self.magic);
        Ok(())
    }

    /// Writes the table behind the sound. Another packet has to follow, to which the pointer leads when no table can be written.
    pub(crate) fn finish(self, out: &mut Output<'_>) -> Result<()> {
        let place = out.position()?;
        if let Some(content) = render(&self.places, self.packet_frames) {
            out.write(&packet_header(TABLE, content.len() as u64))?;
            out.write(&content)?;
        }
        out.overwrite(self.pointer, &render_pointer(place - self.pointer))
    }
}

fn render_pointer(distance: u64) -> Vec<u8> {
    let mut data = packet_header(POINTER, POINTER_BYTES as u64);
    let end = data.len() + POINTER_BYTES;
    data.extend(number(distance));
    data.resize(end, 0);
    data
}

/// `None` when the packets have so different lengths that every table would be too long.
fn render(places: &[u64], packet_frames: u64) -> Option<Vec<u8>> {
    let least = (0..MOST_DISTANCE)
        .find(|&power| packet_frames << power >= FRAMES_APART)
        .unwrap_or(MOST_DISTANCE);
    (least..=MOST_DISTANCE).find_map(|power| render_with(places, power))
}

fn push_number(writer: &mut BitWriter, value: u64) {
    for byte in number(value) {
        writer.push(byte.into(), 8);
    }
}

fn render_with(places: &[u64], power: u32) -> Option<Vec<u8>> {
    let mut writer = BitWriter::default();
    let count = places.len().div_ceil(1 << power);
    push_number(&mut writer, count as u64);
    writer.push(power, DISTANCE_BITS);
    let mut before = [0; 2];
    for (index, &place) in places.iter().step_by(1 << power).enumerate() {
        if index < before.len() {
            push_number(&mut writer, place);
        } else {
            let [second_last, last] = before;
            let change = (place - last).cast_signed() - (last - second_last).cast_signed();
            // The lowest bit is the sign.
            let code = change.unsigned_abs() << 1 | u64::from(change < 0);
            let high = code >> LOW_BITS;
            if writer.bytes.len() as u64 + high / 8 > MOST_BYTES as u64 {
                return None;
            }
            for _ in 0..high {
                writer.push(0, 1);
            }
            writer.push(1, 1);
            writer.push((code & ((1 << LOW_BITS) - 1)) as u32, LOW_BITS);
        }
        before = [before[1], place];
    }
    Some(writer.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// From a file of the encoder of the authors, whose packets hold 64 frames.
    #[test]
    fn a_short_table_is_that_of_the_authors() {
        assert_eq!(render(&[45], 64).unwrap(), [0x01, 0x12, 0xd0]);
    }

    #[test]
    fn differences_have_a_sign_and_a_long_part() {
        // The third place is 3 bytes nearer, the fourth 3000 bytes farther than expected.
        let places = [50, 150, 247, 3344];
        let bits = [
            "00000100",
            "0000",
            "00110010",
            "10000001",
            "00010110",
            "1000000000111",
            "01011101110000",
        ];
        let bits = bits.concat();
        let expected: Vec<u8> = bits
            .as_bytes()
            .chunks(8)
            .map(|byte| {
                byte.iter()
                    .zip((0..8).rev())
                    .fold(0, |sum, (bit, shift)| sum | (bit - b'0') << shift)
            })
            .collect();
        assert_eq!(render(&places, 128).unwrap(), expected);
    }

    #[test]
    fn long_files_get_places_farther_apart() {
        let places: Vec<u64> = (0..100_000).map(|index| 50 + index * 9000 + index % 7 * 100).collect();
        let table = render(&places, 128).unwrap();
        assert!(table.len() <= MOST_BYTES + 2);
        // Two bytes of the number of places, then their distance.
        assert_eq!(table[2] >> 4, 3);
    }

    #[test]
    fn senseless_lengths_have_no_table() {
        let places: Vec<u64> = (0..200_000).map(|index| 50 + index * index * 1000).collect();
        assert_eq!(render(&places, 16_384), None);
    }

    #[test]
    fn the_pointer_always_has_the_same_length() {
        for distance in [0, 127, 128, 1 << 40, (1 << 63) - 1] {
            assert_eq!(render_pointer(distance).len(), 12);
        }
    }
}
