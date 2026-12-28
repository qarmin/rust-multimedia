//! Silent units, which begin anew and so need nothing of what came before.

use alloc::vec::Vec;

use super::{
    MajorSync, TrueHdDecoder,
    header::{MOST_SUBSTREAMS, UNIT_HEADER_BYTES, Unit, checksums_of, xor},
    substream::{NewStart, remainder},
};
use crate::bits::BitWriter;

const CHECKSUM_FLAG: u16 = 1 << 13;

/// A silent unit with the major sync of `unit`, which has to have one.
pub(crate) fn silent_unit(unit: &[u8]) -> Option<Vec<u8>> {
    let unit = Unit::parse(unit, None)?;
    let sync = unit.sync?;
    let mut parts: [Part; MOST_SUBSTREAMS] = Default::default();
    for (index, part) in parts.iter_mut().enumerate().take(sync.substreams) {
        let (data, checksums) = unit.directory.substream(unit.data, index)?;
        part.data = silent_start(data, sync.unit_samples())?;
        part.flags = if checksums.is_some() { CHECKSUM_FLAG } else { 0 };
    }
    let head = unit.data.get(..UNIT_HEADER_BYTES + sync.bytes)?;
    joined(head, parts.get(..sync.substreams)?)
}

/// Samples of one channel in what [`silent_unit`] makes.
pub(crate) fn unit_samples_of(unit: &[u8]) -> Option<i64> {
    Some(MajorSync::parse(unit)?.unit_samples() as i64)
}

/// The units of a damaged packet that can still be decoded with silence behind them, together `samples` long, and how many are kept.
pub(crate) fn with_good_start(packet: &[u8], samples: i64) -> Option<(Vec<u8>, i64)> {
    let silent = silent_unit(packet)?;
    let sync = MajorSync::parse(packet)?;
    let unit_samples = unit_samples_of(packet)?;
    let mut decoder = TrueHdDecoder::with_spec(sync.spec());
    decoder.decode_packet(packet).err()?;
    let kept = decoder.good as i64;
    let good = packet.get(..decoder.good_bytes)?;
    if kept <= 0 || kept > samples {
        return None;
    }
    let mut new = good.to_vec();
    for _ in 0..(samples - kept) / unit_samples {
        new.extend_from_slice(&silent);
    }
    Some((new, kept))
}

#[derive(Default)]
struct Part {
    data: Vec<u8>,
    /// Of its entry in the directory.
    flags: u16,
}

/// Puts a unit together. `head` is everything in front of the directory; its length and check are set here.
fn joined(head: &[u8], parts: &[Part]) -> Option<Vec<u8>> {
    let mut directory = Vec::new();
    let mut body = Vec::new();
    for Part { data, flags } in parts {
        body.extend_from_slice(data);
        if flags & CHECKSUM_FLAG != 0 {
            body.extend(checksums_of(data));
        }
        directory.extend((flags | u16::try_from(body.len() / 2).ok()?).to_be_bytes());
    }
    let mut unit = [head, &directory, &body].concat();
    let words = u16::try_from(unit.len() / 2).ok().filter(|words| words >> 12 == 0)?;
    let first = unit.first_chunk_mut::<UNIT_HEADER_BYTES>()?;
    [first[0], first[1]] = words.to_be_bytes();
    let parity = xor(first) ^ xor(&directory);
    first[0] |= (parity >> 4 ^ parity & 0xf ^ 0xf) << 4;
    Some(unit)
}

/// The new start of a substream with one block in which every channel has no bits and no filter.
fn silent_start(data: &[u8], samples: usize) -> Option<Vec<u8>> {
    let start = NewStart::find(data)?;
    let mut writer = BitWriter::default();
    for bit in 0..start.checksum {
        let is_set = data.get(bit / 8)? >> (7 - bit % 8) & 1 == 1;
        let stays = bit != start.has_checks && !start.check_of_sound.contains(&bit);
        writer.push((is_set && stays).into(), 1);
    }
    let checksum = remainder(&writer.bytes, NewStart::MARK..start.checksum);
    writer.push(checksum.into(), 8);
    // Nothing changes what may be changed.
    writer.push(0, 1);
    writer.push(1, 1);
    writer.push(samples as u32, 9);
    // No matrices, shifts and steps.
    writer.push(0, 3);
    for _ in 0..start.channels {
        // No filters and offset, values without a code and of no bits. Decoders do not agree on what holds without it.
        writer.push(1, 1);
        writer.push(0, 3 + 2 + 5);
    }
    // The last block.
    writer.push(1, 1);
    if writer.bytes.len() % 2 != 0 {
        writer.bytes.push(0);
    }
    Some(writer.bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codecs::truehd::Group;

    #[test]
    fn silent_units_begin_like_their_models() {
        let file = include_bytes!("../../../tests/corpus/truehd/surround.thd");
        let silent = silent_unit(file).unwrap();
        let group = Group::parse(&silent).unwrap();
        assert_eq!(group.sync, Group::parse(file).unwrap().sync);
        assert_eq!(group.bytes, silent.len());
        assert_eq!(group.samples, 40);
    }

    #[test]
    fn units_in_front_of_damage_stay() {
        let file = include_bytes!("../../../tests/corpus/truehd/surround.thd");
        let group = Group::parse(file).unwrap();
        let mut packet = file[..group.bytes].to_vec();
        assert!(with_good_start(&packet, group.samples.into()).is_none());
        packet[group.bytes / 2] ^= 1;
        let (new, kept) = with_good_start(&packet, group.samples.into()).unwrap();
        assert!(kept > 0 && kept < i64::from(group.samples));
        let mut decoder = TrueHdDecoder::with_spec(group.sync.spec());
        decoder.decode_packet(&new).unwrap();
        assert_eq!(decoder.good, group.samples as usize);
    }
}
