//! The settings of H.264 and HEVC as MP4 and Matroska keep them, made from the parameter sets of a stream:
//! ISO/IEC 14496-15 sections 5.3.3.1 and 8.3.3.1.

use crate::{
    codecs::sets::{samples, skip_layers, unescaped},
    decoders::common::bit_reader::BitReader,
    media::VideoCodec,
};

/// Every unit has a length of four bytes in front of it.
pub(super) const LENGTH_BYTES: usize = 4;
const LENGTH_CODE: u8 = LENGTH_BYTES as u8 - 1;

fn write_unit(out: &mut Vec<u8>, unit: &[u8]) -> Option<()> {
    out.extend(u16::try_from(unit.len()).ok()?.to_be_bytes());
    out.extend_from_slice(unit);
    Some(())
}

/// `avcC` from sequence and picture parameter sets, which may be those of several streams: then it tells a profile and a
/// level that are enough for all of them.
pub(crate) fn avc_record(sequences: &[&[u8]], pictures: &[&[u8]]) -> Option<Vec<u8>> {
    const VERSION: u8 = 1;
    /// The profiles whose records end with the format of the samples.
    const WITH_SAMPLES: [u8; 4] = [100, 110, 122, 144];
    const HEADER: usize = 4;
    let first = sequences.first()?;
    let headers: Option<Vec<[u8; 3]>> = sequences
        .iter()
        .map(|unit| unit.get(1..HEADER)?.try_into().ok())
        .collect();
    let headers = headers?;
    let profile = headers.iter().map(|header| header[0]).max()?;
    let compatibility = headers.iter().fold(u8::MAX, |all, header| all & header[1]);
    let level = headers.iter().map(|header| header[2]).max()?;
    let mut record = vec![VERSION, profile, compatibility, level, 0xFC | LENGTH_CODE];
    record.push(0xE0 | u8::try_from(sequences.len()).ok().filter(|&count| count < 32)?);
    for unit in sequences {
        write_unit(&mut record, unit)?;
    }
    record.push(u8::try_from(pictures.len()).ok()?);
    for unit in pictures {
        write_unit(&mut record, unit)?;
    }
    if WITH_SAMPLES.contains(&profile) {
        // the older profiles have nothing but the usual samples and do not tell it
        let with_samples = sequences
            .iter()
            .zip(&headers)
            .find(|(_, header)| WITH_SAMPLES.contains(&header[0]))
            .map_or(*first, |(unit, _)| unit);
        let bytes = unescaped(with_samples);
        let samples = samples(&mut BitReader::new(bytes.get(HEADER..)?), false)?;
        record.extend([
            0xFC | samples.chroma,
            0xF8 | samples.luma_depth,
            0xF8 | samples.chroma_depth,
            0,
        ]);
    }
    Some(record)
}

/// Bytes of `profile_tier_level` for all layers.
const PROFILE: usize = 12;

/// The profile, tier and level that are enough for several streams, ISO/IEC 14496-15 section 8.3.3.1.2.
fn common_profile(profiles: &[[u8; PROFILE]]) -> Option<[u8; PROFILE]> {
    const TIER: u8 = 0x20;
    const NUMBER: u8 = 0x1F;
    let mut common = *profiles.iter().max_by_key(|[first, ..]| first & NUMBER)?;
    let [first, all_flags @ .., highest] = &mut common;
    for [other, flags @ .., level] in profiles {
        *first |= other & TIER;
        // they only hold when they do in every stream
        for (all, flags) in all_flags.iter_mut().zip(flags) {
            *all &= flags;
        }
        *highest = (*highest).max(*level);
    }
    Some(common)
}

/// `hvcC` from the parameter sets of video, sequences and pictures, which may be those of several streams.
pub(crate) fn hevc_record(sets: [&[&[u8]]; 3]) -> Option<Vec<u8>> {
    const VERSION: u8 = 1;
    const TYPES: [u8; 3] = [32, 33, 34];
    /// All of them are here, not in the stream.
    const COMPLETE: u8 = 0x80;
    /// The header of the unit and the byte with the layers.
    const BEFORE_PROFILE: usize = 3;
    let [_, sequences, _] = sets;
    let bytes = unescaped(sequences.first()?);
    let layers = *bytes.get(BEFORE_PROFILE - 1)?;
    let (more_layers, is_nested) = (layers >> 1 & 7, layers & 1);
    let profiles: Option<Vec<[u8; PROFILE]>> = sequences
        .iter()
        .map(|unit| {
            let bytes = unescaped(unit);
            bytes.get(BEFORE_PROFILE..BEFORE_PROFILE + PROFILE)?.try_into().ok()
        })
        .collect();
    let profile = common_profile(&profiles?)?;
    let mut reader = BitReader::new(bytes.get(BEFORE_PROFILE + PROFILE..)?);
    skip_layers(&mut reader, u32::from(more_layers));
    let samples = samples(&mut reader, true)?;
    let mut record = vec![VERSION];
    record.extend_from_slice(&profile);
    // no limits for slices, tiles or the frame rate are told
    record.extend([0xF0, 0, 0xFC, 0xFC | samples.chroma]);
    record.extend([0xF8 | samples.luma_depth, 0xF8 | samples.chroma_depth, 0, 0]);
    record.push((more_layers + 1) << 3 | is_nested << 2 | LENGTH_CODE);
    record.push(sets.len() as u8);
    for (kind, units) in TYPES.into_iter().zip(sets) {
        record.push(COMPLETE | kind);
        record.extend(u16::try_from(units.len()).ok()?.to_be_bytes());
        for unit in units {
            write_unit(&mut record, unit)?;
        }
    }
    Some(record)
}

/// Takes the length of a unit and the unit off the front.
fn take_unit<'r>(rest: &mut &'r [u8]) -> Option<&'r [u8]> {
    let length = take_short(rest)?;
    rest.split_off(..length.into())
}

fn take_short(rest: &mut &[u8]) -> Option<u16> {
    let (short, behind) = rest.split_first_chunk()?;
    *rest = behind;
    Some(u16::from_be_bytes(*short))
}

/// How many bytes the lengths of units have, and the parameter sets of an `avcC` or `hvcC`. `None` for anything else.
pub(super) fn sets(codec: VideoCodec, record: &[u8]) -> Option<(usize, Vec<&[u8]>)> {
    const VERSION: u8 = 1;
    const AVC_HEAD: usize = 5;
    const HEVC_HEAD: usize = 22;
    const COUNT_OF_SEQUENCES: u8 = 0x1F;
    let head = match codec {
        VideoCodec::H264 => AVC_HEAD,
        VideoCodec::Hevc => HEVC_HEAD,
        _ => return None,
    };
    let (head, mut rest) = record
        .split_at_checked(head)
        .filter(|_| record.starts_with(&[VERSION]))?;
    let length_bytes = usize::from(head.last()? & 3) + 1;
    let mut sets = Vec::new();
    if codec == VideoCodec::H264 {
        for mask in [COUNT_OF_SEQUENCES, u8::MAX] {
            for _ in 0..rest.split_off_first()? & mask {
                sets.push(take_unit(&mut rest)?);
            }
        }
    } else {
        for _ in 0..*rest.split_off_first()? {
            let _kind = rest.split_off_first()?;
            for _ in 0..take_short(&mut rest)? {
                sets.push(take_unit(&mut rest)?);
            }
        }
    }
    Some((length_bytes, sets))
}

/// `vpcC` of a VP9 key frame, from `uncompressed_header` of the VP9 specification section 6.2.
pub(super) fn vp9_record(frame: &[u8]) -> Option<Vec<u8>> {
    const MARKER: u32 = 2;
    const SYNC: u32 = 0x49_83_42;
    const RGB: u32 = 7;
    const LEVEL_4_1: u8 = 41;
    const UNKNOWN: u8 = 2;
    let mut reader = BitReader::new(frame);
    if reader.read(2) != MARKER {
        return None;
    }
    let profile = reader.read(1) | reader.read(1) << 1;
    if profile == 3 {
        reader.skip(1);
    }
    let (shows_known, is_inter) = (reader.flag(), reader.flag());
    if shows_known || is_inter {
        return None;
    }
    // shown and resilient against errors
    reader.skip(2);
    if reader.read(24) != SYNC {
        return None;
    }
    let depth = match (profile >= 2).then(|| reader.flag()) {
        None => 8,
        Some(false) => 10,
        Some(true) => 12,
    };
    let is_rgb = reader.read(3) == RGB;
    let is_full = is_rgb || reader.flag();
    let sampling = match (is_rgb, profile & 1 == 1) {
        (true, _) => 3,
        // even places of chroma samples next to luma
        (false, false) => 1,
        (false, true) => match (reader.flag(), reader.flag()) {
            (true, true) => 1,
            (true, false) => 2,
            (false, _) => 3,
        },
    };
    let format = depth << 4 | sampling << 1 | u8::from(is_full);
    (!reader.is_overread()).then(|| vec![profile as u8, LEVEL_4_1, format, UNKNOWN, UNKNOWN, UNKNOWN, 0, 0])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_profile_for_two_streams_promises_what_both_do() {
        let profile = |first: u8, flags: u8, level: u8| {
            let mut profile = [flags; PROFILE];
            (profile[0], profile[PROFILE - 1]) = (first, level);
            profile
        };
        let [main, high] = [profile(0x01, 0x60, 93), profile(0x22, 0x28, 120)];
        assert_eq!(common_profile(&[main, high]), Some(profile(0x22, 0x20, 120)));
        assert_eq!(common_profile(&[main]), Some(main));
    }

    #[test]
    fn records_give_their_sets_back() {
        let sequence: &[u8] = &[0x67, 0x42, 0xC0, 0x0A, 0xDD];
        let pictures: [&[u8]; 2] = [&[0x68, 1], &[0x68, 2, 3]];
        let record = avc_record(&[sequence], &pictures).unwrap();
        assert_eq!(
            sets(VideoCodec::H264, &record),
            Some((LENGTH_BYTES, vec![sequence, pictures[0], pictures[1]]))
        );
        assert_eq!(sets(VideoCodec::H264, &record[..record.len() - 1]), None);
        let head = [&[1][..], &[0; 20], &[3, 2]].concat();
        let record = [&head[..], &[32, 0, 1, 0, 1, 64], &[34, 0, 2, 0, 1, 68, 0, 1, 69]].concat();
        let expected: Vec<&[u8]> = vec![&[64], &[68], &[69]];
        assert_eq!(sets(VideoCodec::Hevc, &record), Some((LENGTH_BYTES, expected)));
    }

    #[test]
    fn a_frame_of_vp9_tells_its_samples() {
        let frame = [0x82, 0x49, 0x83, 0x42, 0x20, 0, 0];
        assert_eq!(vp9_record(&frame).unwrap()[..3], [0, 41, 0x82]);
        assert!(vp9_record(&[0x86, 0, 0]).is_none());
    }
}
