//! A single wrong byte in the headers of ADX, AU and PCM in WAV, RF64, Wave64 and AIFF. They have no checksum, but say nearly everything twice: with the right byte all sizes and names fit together again.

#[cfg(feature = "adx")]
mod adx;
#[cfg(feature = "wav")]
mod wave64;

use std::ops::Range;

use super::Patches;
use crate::{error::Result, input::Input, media::Endian};

/// Names, sizes and the description of the sound lie in front of it, within this many bytes.
const HEAD_BYTES: usize = 1 << 16;
/// Every byte up to here is tried with all other values.
const SEARCHED_BYTES: usize = 512;
const MAX_CHUNKS: usize = 64;
const CHUNK_HEADER_BYTES: usize = 8;
/// Name and size of the file and the name of its kind.
const FORM_BYTES: usize = 12;
/// Offset and size of blocks in front of the samples of AIFF.
const SOUND_HEADER_BYTES: u64 = 8;
const MAX_SAMPLE_BYTES: u64 = 8;

/// The two families of files with chunks.
#[derive(Clone, Copy)]
enum Kind {
    Wav { endian: Endian },
    Aiff { is_compressed: bool },
}

impl Kind {
    fn read(form: &[u8; FORM_BYTES]) -> Option<Self> {
        Some(match (form.first_chunk::<4>()?, form.last_chunk::<4>()?) {
            (b"RIFF" | b"RF64" | b"BW64", b"WAVE") => Self::Wav { endian: Endian::Little },
            (b"RIFX", b"WAVE") => Self::Wav { endian: Endian::Big },
            (b"FORM", b"AIFF") => Self::Aiff { is_compressed: false },
            (b"FORM", b"AIFC") => Self::Aiff { is_compressed: true },
            _ => return None,
        })
    }

    const fn endian(self) -> Endian {
        match self {
            Self::Wav { endian } => endian,
            Self::Aiff { .. } => Endian::Big,
        }
    }

    const fn names(self) -> [[u8; 4]; 2] {
        match self {
            Self::Wav { .. } => [*b"fmt ", *b"data"],
            Self::Aiff { .. } => [*b"COMM", *b"SSND"],
        }
    }

    /// Whether the description of PCM agrees with itself, and what the size of the sound has to be, as far as it tells.
    fn describes(self, body: &[u8]) -> Option<Option<u64>> {
        match self {
            Self::Wav { endian } => is_pcm_format(body, endian).then_some(None),
            Self::Aiff { is_compressed } => bytes_of_common(body, is_compressed).map(Some),
        }
    }
}

fn u16_at(data: &[u8], place: usize, endian: Endian) -> Option<u16> {
    let &bytes = data.get(place..)?.first_chunk()?;
    Some(match endian {
        Endian::Little => u16::from_le_bytes(bytes),
        Endian::Big => u16::from_be_bytes(bytes),
    })
}

fn u32_at(data: &[u8], place: usize, endian: Endian) -> Option<u32> {
    let &bytes = data.get(place..)?.first_chunk()?;
    Some(match endian {
        Endian::Little => u32::from_le_bytes(bytes),
        Endian::Big => u32::from_be_bytes(bytes),
    })
}

fn is_pcm_format(body: &[u8], endian: Endian) -> bool {
    /// PCM, floating point, A-law, mu-law and the longer form, which has one of them inside.
    const TAGS: [u16; 5] = [1, 3, 6, 7, 0xfffe];
    /// Without and with an empty extension, and the longer form.
    const LENGTHS: [usize; 3] = [16, 18, 40];
    let short = |place| u16_at(body, place, endian).map(u64::from);
    let long = |place| u32_at(body, place, endian).map(u64::from);
    let fits = || {
        let tag = u16_at(body, 0, endian)?;
        let (channels, rate, bytes_per_second) = (short(2)?, long(4)?, long(8)?);
        let (block, bits) = (short(12)?, short(14)?);
        let sample_bytes = bits / 8;
        Some(
            TAGS.contains(&tag)
                && channels > 0
                && rate > 0
                && bits.is_multiple_of(8)
                && (1..=MAX_SAMPLE_BYTES).contains(&sample_bytes)
                && block == channels * sample_bytes
                && bytes_per_second == rate * block,
        )
    };
    LENGTHS.contains(&body.len()) && fits().unwrap_or(false)
}

/// The size of the sound that the description of AIFF leads to, `None` when it is no PCM.
fn bytes_of_common(body: &[u8], is_compressed: bool) -> Option<u64> {
    const BYTES: usize = 18;
    const PCM: [&[u8; 4]; 12] = [
        b"NONE", b"twos", b"sowt", b"raw ", b"in24", b"in32", b"42ni", b"23ni", b"fl32", b"FL32", b"fl64", b"FL64",
    ];
    /// One byte for a sample, whatever the field with the bits says.
    const LAWS: [&[u8; 4]; 4] = [b"alaw", b"ALAW", b"ulaw", b"ULAW"];
    if body.len() < BYTES || is_compressed != (body.len() > BYTES) {
        return None;
    }
    let short = |place| u16_at(body, place, Endian::Big).map(u64::from);
    let (channels, frames, bits) = (short(0)?, u32_at(body, 2, Endian::Big)?, short(6)?);
    let codec = body.get(BYTES..).and_then(<[u8]>::first_chunk::<4>);
    let sample_bytes = match codec {
        Some(codec) if LAWS.contains(&codec) => 1,
        Some(codec) if !PCM.contains(&codec) => return None,
        _ => bits.div_ceil(8),
    };
    let is_sound = channels > 0 && frames > 0 && (1..=MAX_SAMPLE_BYTES).contains(&sample_bytes);
    is_sound.then(|| SOUND_HEADER_BYTES + u64::from(frames) * channels * sample_bytes)
}

/// Sizes of the file and of the sound in the chunk that stands first in RF64, where the usual fields have no room for them.
#[derive(Clone, Copy)]
struct LongSizes {
    file: u64,
    sound: u64,
}

impl LongSizes {
    /// `None` for other files, and when the chunk is not where it has to be.
    fn read(head: &[u8]) -> Option<Self> {
        const NAME: &[u8] = b"ds64";
        /// Three sizes of 64 bits and the length of a table for other chunks.
        const BYTES: u32 = 28;
        if !head.starts_with(b"RF64") && !head.starts_with(b"BW64") {
            return None;
        }
        let chunk = head.get(FORM_BYTES..)?;
        let is_long_enough = u32_at(chunk, NAME.len(), Endian::Little)? >= BYTES;
        let body = chunk.strip_prefix(NAME)?.get(size_of::<u32>()..)?;
        let (file, rest) = body.split_first_chunk()?;
        is_long_enough.then_some(Self {
            file: u64::from_le_bytes(*file),
            sound: u64::from_le_bytes(*rest.first_chunk()?),
        })
    }
}

/// A size that stands in the long chunk when its own field is full.
fn size_of_field(field: u32, long: Option<u64>) -> u64 {
    long.filter(|_| field == u32::MAX).unwrap_or_else(|| field.into())
}

fn is_name(id: [u8; 4]) -> bool {
    id.iter().all(|byte| (b' '..=b'~').contains(byte))
}

/// Where the chunk of sound lies in a file of `size` bytes, when everything in front of it is right.
fn sound_in(head: &[u8], size: u64) -> Option<(Kind, Range<u64>)> {
    let kind = Kind::read(head.first_chunk()?)?;
    let endian = kind.endian();
    let long = LongSizes::read(head);
    let told_size = size_of_field(u32_at(head, 4, endian)?, long.map(|long| long.file));
    if told_size.checked_add(CHUNK_HEADER_BYTES as u64) != Some(size) {
        return None;
    }
    let [description, sound] = kind.names();
    let mut told: Option<Option<u64>> = None;
    let mut place = FORM_BYTES;
    for _ in 0..MAX_CHUNKS {
        let &id = head.get(place..)?.first_chunk::<4>()?;
        let bytes = u32_at(head, place + id.len(), endian)?;
        let start = place + CHUNK_HEADER_BYTES;
        if id == sound {
            let bytes = size_of_field(bytes, long.map(|long| long.sound));
            let end = (start as u64).checked_add(bytes)?;
            let fits = told?.is_none_or(|told: u64| told == bytes);
            return (fits && bytes > 0 && end <= size).then_some((kind, start as u64..end));
        }
        let end = start.checked_add(bytes as usize)?;
        if id == description {
            told = Some(kind.describes(head.get(start..end)?)?);
        } else if !is_name(id) {
            return None;
        }
        place = end.checked_next_multiple_of(2)?;
    }
    None
}

/// Whether nothing but whole chunks lie between the sound and the end of the file.
fn ends_well(input: &mut Input<'_>, start: u64, kind: Kind, mut end: u64, size: u64) -> Result<bool> {
    for _ in 0..MAX_CHUNKS {
        let next = end.next_multiple_of(2);
        if end == size || next == size {
            return Ok(true);
        }
        let header = input.up_to(start + next, CHUNK_HEADER_BYTES)?;
        let (Some(&id), Some(bytes)) = (header.first_chunk::<4>(), u32_at(header, 4, kind.endian())) else {
            return Ok(false);
        };
        end = next + CHUNK_HEADER_BYTES as u64 + u64::from(bytes);
        if !is_name(id) || end > size {
            return Ok(false);
        }
    }
    Ok(false)
}

/// Whether a file of AU is as long as its header tells, with nothing but text and zeros between the header and the sound.
fn is_whole_au(head: &[u8], size: u64) -> bool {
    const HEADER_BYTES: usize = 24;
    let number = |place| u32_at(head, place, Endian::Big);
    let fits = || {
        let (sound, bytes, encoding) = (number(4)?, number(8)?, number(12)?);
        let (rate, channels) = (number(16)?, number(20)?);
        let mut parts = head.get(HEADER_BYTES..sound as usize)?.splitn(2, |&byte| byte == 0);
        let is_text = |byte: &u8| matches!(byte, b' '..=b'~' | b'\t' | b'\r' | b'\n');
        let is_note = parts.next().is_none_or(|text| text.iter().all(is_text))
            && parts.next().is_none_or(|rest| rest.iter().all(|&byte| byte == 0));
        Some(
            is_note
                && bytes > 0
                && u64::from(sound) + u64::from(bytes) == size
                && matches!(encoding, 1..=7 | 23..=27)
                && rate > 0
                && (1..=u32::from(u8::MAX)).contains(&channels),
        )
    };
    head.starts_with(b".snd") && fits().unwrap_or(false)
}

fn is_right(input: &mut Input<'_>, start: u64, head: &[u8], size: u64) -> Result<bool> {
    if is_whole_au(head, size) {
        return Ok(true);
    }
    #[cfg(feature = "adx")]
    if adx::is_whole(input, start, head, size)? {
        return Ok(true);
    }
    #[cfg(feature = "wav")]
    if wave64::is_whole(input, start, head, size)? {
        return Ok(true);
    }
    match sound_in(head, size) {
        Some((kind, sound)) => ends_well(input, start, kind, sound.end, size),
        None => Ok(false),
    }
}

/// The one byte that makes the headers right. Nothing when they are right already, when no byte is enough, and when several would do.
pub(super) fn find(input: &mut Input<'_>, start: u64) -> Result<Patches> {
    let size = input.size().saturating_sub(start);
    let mut head = input.up_to(start, HEAD_BYTES)?.to_vec();
    if is_right(input, start, &head, size)? {
        return Ok(Patches::new());
    }
    let cancel = input.control().cancel.clone();
    let mut found = None;
    for place in 0..head.len().min(SEARCHED_BYTES) {
        cancel.check()?;
        let Some(old) = head.get(place).copied() else { break };
        for wrong in 1..=u8::MAX {
            if let Some(byte) = head.get_mut(place) {
                *byte = old ^ wrong;
            }
            if is_right(input, start, &head, size)? && found.replace((start + place as u64, old ^ wrong)).is_some() {
                return Ok(Patches::new());
            }
        }
        if let Some(byte) = head.get_mut(place) {
            *byte = old;
        }
    }
    Ok(found.into_iter().collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Control;

    fn wav() -> Vec<u8> {
        let sound = [7; 10];
        let parts: [&[u8]; 14] = [
            b"RIFF",
            &(4 + 24 + 12 + 18 + 12_u32).to_le_bytes(),
            b"WAVEfmt ",
            &16_u32.to_le_bytes(),
            &1_u16.to_le_bytes(),
            &1_u16.to_le_bytes(),
            &44_100_u32.to_le_bytes(),
            &88_200_u32.to_le_bytes(),
            &2_u16.to_le_bytes(),
            &16_u16.to_le_bytes(),
            b"LIST\x04\0\0\0INFO",
            b"data\x0a\0\0\0",
            &sound,
            b"note\x03\0\0\0abc\0",
        ];
        parts.concat()
    }

    fn aiff() -> Vec<u8> {
        let sound = [7; 12];
        let parts: [&[u8]; 6] = [
            b"FORM",
            &(4 + 26 + 16 + 12_u32).to_be_bytes(),
            b"AIFFCOMM\0\0\0\x12",
            b"\0\x02\0\0\0\x03\0\x10\x40\x0e\xac\x44\0\0\0\0\0\0",
            b"SSND\0\0\0\x14\0\0\0\0\0\0\0\0",
            &sound,
        ];
        parts.concat()
    }

    fn found(data: &[u8]) -> Patches {
        find(&mut Input::new(Box::new(data), Control::default()), 0).unwrap()
    }

    #[test]
    fn names_sizes_and_channels_are_put_right() {
        for (whole, places) in [
            (wav(), vec![0, 9, 12, 16, 22, 34, 49, 53]),
            (aiff(), vec![1, 10, 13, 19, 39, 45]),
        ] {
            assert!(found(&whole).is_empty());
            for place in places {
                for wrong in [1, 0x40, 0xff] {
                    let mut damaged = whole.clone();
                    damaged[place] ^= wrong;
                    let expected = Patches::from([(place as u64, whole[place])]);
                    assert_eq!(found(&damaged), expected, "{place} {wrong}");
                }
            }
        }
    }

    #[test]
    fn the_header_of_au_is_put_right() {
        let numbers = [32_u32, 40, 3, 8000, 2].map(u32::to_be_bytes);
        let whole = [&b".snd"[..], numbers.as_flattened(), b"a note\0\0", &[0x91; 40]].concat();
        assert!(found(&whole).is_empty());
        for (place, wrong) in [(0, 1), (3, 0x20), (5, 1), (7, 0x18), (7, 0x20), (10, 4), (11, 8)] {
            let mut damaged = whole.clone();
            damaged[place] ^= wrong;
            let expected = Patches::from([(place as u64, whole[place])]);
            assert_eq!(found(&damaged), expected, "{place}");
        }
    }

    #[test]
    fn long_sizes_are_put_right() {
        let sound = [7; 12];
        let format = &wav()[12..36];
        let parts: [&[u8]; 8] = [
            b"RF64\xff\xff\xff\xffWAVEds64\x1c\0\0\0",
            &(4 + 36 + 24 + 8 + 12_u64).to_le_bytes(),
            &12_u64.to_le_bytes(),
            &6_u64.to_le_bytes(),
            &[0; 4],
            format,
            b"data\xff\xff\xff\xff",
            &sound,
        ];
        let whole = parts.concat();
        assert!(found(&whole).is_empty());
        for place in [0, 2, 5, 9, 13, 16, 20, 27, 35, 48, 53, 58, 72, 76, 79] {
            let mut damaged = whole.clone();
            damaged[place] ^= 0x55;
            let expected = Patches::from([(place as u64, whole[place])]);
            assert_eq!(found(&damaged), expected, "{place}");
        }
    }

    #[test]
    fn frames_of_other_codecs_are_no_wrong_channels() {
        // As long as 17 samples of 16 bits in two channels, or two blocks of QuickTime.
        let of_codec = |codec: &[u8; 4], channels: u8| {
            let sound = [7; 68];
            let parts: [&[u8]; 7] = [
                b"FORM",
                &(4 + 32 + 16 + 68_u32).to_be_bytes(),
                b"AIFCCOMM\0\0\0\x18\0",
                &[channels],
                b"\0\0\0\x11\0\x10\x40\x0e\xac\x44\0\0\0\0\0\0",
                &[codec.as_slice(), b"\0\0SSND\0\0\0\x4c\0\0\0\0\0\0\0\0"].concat(),
                &sound,
            ];
            parts.concat()
        };
        assert!(found(&of_codec(b"twos", 2)).is_empty());
        assert_eq!(found(&of_codec(b"twos", 3)), Patches::from([(21, 2)]));
        assert!(found(&of_codec(b"ima4", 3)).is_empty());
        assert!(found(&of_codec(b"ima4", 4)).is_empty());
    }

    #[test]
    fn files_that_miss_more_are_left_alone() {
        let mut two = wav();
        two[12] = 0;
        two[49] = 0;
        assert!(found(&two).is_empty());
        let mut short = wav();
        short[12] = 0;
        short.truncate(60);
        assert!(found(&short).is_empty());
        assert!(found(b"nothing of that kind").is_empty());
    }
}
