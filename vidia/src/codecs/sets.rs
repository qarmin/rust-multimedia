//! Fields of the parameter sets of H.264 and HEVC that are needed without decoding anything.

use crate::decoders::common::bit_reader::BitReader;

/// The format of the samples in a sequence parameter set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Samples {
    pub(crate) has_separate_planes: bool,
    pub(crate) chroma: u8,
    pub(crate) luma_depth: u8,
    pub(crate) chroma_depth: u8,
}

/// Without the bytes that keep start codes out of a unit.
pub(crate) fn unescaped(unit: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(unit.len());
    let mut zeros = 0;
    for &byte in unit {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        bytes.push(byte);
    }
    bytes
}

/// Appends a unit with the bytes that keep start codes out of it.
#[cfg(feature = "convert")]
pub(crate) fn escape(bytes: &[u8], out: &mut Vec<u8>) {
    const ESCAPE: u8 = 3;
    let mut zeros = 0;
    for &byte in bytes {
        if zeros >= 2 && byte <= ESCAPE {
            out.push(ESCAPE);
            zeros = 0;
        }
        zeros = if byte == 0 { zeros + 1 } else { 0 };
        out.push(byte);
    }
}

/// Kind and content of every `sei_message` of ITU-T H.265 section 7.3.5 in a unit without its header.
pub(crate) fn messages(mut rest: &[u8]) -> impl Iterator<Item = (usize, &[u8])> {
    /// Every byte of this value adds to the number and another one follows.
    fn number(rest: &mut &[u8]) -> Option<usize> {
        const MORE: u8 = 0xFF;
        let more = rest.iter().take_while(|&&byte| byte == MORE).count();
        let last = *rest.get(more)?;
        *rest = rest.get(more + 1..)?;
        Some(more * usize::from(MORE) + usize::from(last))
    }
    std::iter::from_fn(move || {
        let (kind, size) = (number(&mut rest)?, number(&mut rest)?);
        let (payload, behind) = rest.split_at_checked(size)?;
        rest = behind;
        Some((kind, payload))
    })
}

/// `ue(v)`
pub(crate) fn golomb(reader: &mut BitReader<'_>) -> u32 {
    const MOST_ZEROS: u32 = 31;
    let mut zeros = 0;
    while zeros < MOST_ZEROS && !reader.is_overread() && !reader.flag() {
        zeros += 1;
    }
    (1 << zeros) - 1 + reader.read(zeros)
}

/// ITU-T H.264 section 9.1.1.
pub(crate) fn signed_golomb(reader: &mut BitReader<'_>) -> i64 {
    let code = i64::from(golomb(reader));
    if code % 2 == 0 { -code / 2 } else { code / 2 + 1 }
}

/// The fields that both codecs begin with; HEVC has the size of the picture between them.
pub(crate) fn samples(reader: &mut BitReader<'_>, has_size: bool) -> Option<Samples> {
    const SEPARATE: u32 = 3;
    let _number = golomb(reader);
    let chroma = golomb(reader);
    let has_separate_planes = chroma == SEPARATE && reader.flag();
    if has_size {
        golomb(reader);
        golomb(reader);
        if reader.flag() {
            for _ in 0..4 {
                golomb(reader);
            }
        }
    }
    let (luma, chroma_depth) = (golomb(reader), golomb(reader));
    if reader.is_overread() || chroma > SEPARATE || luma.max(chroma_depth) > 8 {
        return None;
    }
    Some(Samples {
        has_separate_planes,
        chroma: chroma as u8,
        luma_depth: luma as u8,
        chroma_depth: chroma_depth as u8,
    })
}

/// The rest of `profile_tier_level` of ITU-T H.265 section 7.3.3.
pub(crate) fn skip_layers(reader: &mut BitReader<'_>, more_layers: u32) {
    const FLAG_PAIRS: u32 = 8;
    const PROFILE_BITS: u32 = 88;
    const LEVEL_BITS: u32 = 8;
    if more_layers == 0 {
        return;
    }
    let present: Vec<_> = (0..more_layers).map(|_| (reader.flag(), reader.flag())).collect();
    reader.skip(2 * (FLAG_PAIRS - more_layers));
    for (has_profile, has_level) in present {
        reader.skip(u32::from(has_profile) * PROFILE_BITS + u32::from(has_level) * LEVEL_BITS);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers() {
        // 1, 010, 011, 00100
        let mut reader = BitReader::new(&[0b1010_0110, 0b0100_0000]);
        assert_eq!([0; 4].map(|_| golomb(&mut reader)), [0, 1, 2, 3]);
        assert_eq!(unescaped(&[1, 0, 0, 3, 1, 0, 0, 3]), [1, 0, 0, 1, 0, 0]);
    }
}
