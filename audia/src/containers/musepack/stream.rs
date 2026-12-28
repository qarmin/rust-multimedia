//! All packets of version 8, also behind damage, and how they are written.

use alloc::vec::Vec;
use core::ops::Range;

use super::{seek_table, sv8, track};
use crate::{
    codecs::musepack::header::{DELAY, FRAME_SAMPLES, Header8, number},
    error::{Error, Result},
    input::Input,
    media::{Codec, Track},
};

pub(crate) const SOUND: [u8; 2] = *b"AP";
pub(crate) const END: [u8; 2] = *b"SE";
const HEADER: [u8; 2] = *b"SH";
const CHAPTER: [u8; 2] = *b"CT";
const CHECKSUM_BYTES: usize = 4;
const MOST_HEADER_BYTES: u64 = 64;
const SEARCH_BYTES: usize = 1 << 16;

pub(crate) enum Piece {
    /// The content of a packet with sound.
    Sound(Range<u64>),
    /// A place where no packet begins although one should.
    Gap(u64),
}

pub(crate) struct Stream8 {
    pub(crate) header: Header8,
    /// The description without its checksum.
    config: Vec<u8>,
    /// Where a single wrong byte of the description was put right.
    pub(crate) mended: Option<u64>,
    /// Whole packets in front of the sound, such as the one with the gain.
    pub(crate) front: Vec<Range<u64>>,
    pub(crate) chapters: Vec<Range<u64>>,
    pub(crate) pieces: Vec<Piece>,
    pub(crate) has_end: bool,
}

fn is_whole(content: &[u8]) -> bool {
    content
        .split_first_chunk::<CHECKSUM_BYTES>()
        .is_some_and(|(sum, body)| crc32fast::hash(body) == u32::from_be_bytes(*sum))
}

/// Changes one byte so that the checksum is right, and tells which.
fn mend(content: &mut [u8]) -> Option<u64> {
    for place in 0..content.len() {
        let old = *content.get(place)?;
        for new in 0..=u8::MAX {
            *content.get_mut(place)? = new;
            if is_whole(content) {
                return Some(place as u64);
            }
        }
        *content.get_mut(place)? = old;
    }
    None
}

/// The next place from which on two packets follow each other, or the last one.
fn find_packet(input: &mut Input<'_>, from: u64, end: u64) -> Result<Option<u64>> {
    let mut offset = from;
    while offset + 2 <= end {
        let data = input.up_to(offset, SEARCH_BYTES)?.to_vec();
        for (name, place) in data.windows(2).zip(offset..) {
            if name != SOUND && name != END {
                continue;
            }
            let Ok((name, content)) = or_nothing(sv8::read_header(input, place, end))? else {
                continue;
            };
            if name == END && content.is_empty() {
                return Ok(Some(place));
            }
            if name == SOUND && or_nothing(sv8::read_header(input, content.end, end))?.is_ok() {
                return Ok(Some(place));
            }
        }
        if data.len() < 2 {
            break;
        }
        offset += data.len() as u64 - 1;
    }
    Ok(None)
}

/// Damage is an answer here, everything else an error.
fn or_nothing<T>(result: Result<T>) -> Result<Result<T, ()>> {
    match result {
        Ok(value) => Ok(Ok(value)),
        Err(error) if error.is_damage() => Ok(Err(())),
        Err(error) => Err(error),
    }
}

impl Stream8 {
    /// `None` when the file has another version. `start` is the place of the magic, `end` that of tags behind the sound.
    pub(crate) fn read(input: &mut Input<'_>, start: u64, end: u64) -> Result<Option<Self>> {
        if input.up_to(start, sv8::MAGIC.len())? != sv8::MAGIC {
            return Ok(None);
        }
        let mut offset = start + sv8::MAGIC.len() as u64;
        let mut front = Vec::new();
        let content = loop {
            let (name, content) = sv8::read_header(input, offset, end)?;
            match name {
                HEADER => break content,
                SOUND | END => return Err(Error::damaged("Musepack without a description", offset)),
                _ => front.push(offset..content.end),
            }
            offset = content.end;
        };
        if content.end - content.start > MOST_HEADER_BYTES {
            return Err(Error::damaged("the description of Musepack is too long", offset));
        }
        let len = (content.end - content.start) as usize;
        let mut config = input.take(content.start, len, "the description of Musepack")?;
        let mended = if is_whole(&config) { None } else { mend(&mut config) };
        let config = config.get(CHECKSUM_BYTES..).unwrap_or_default().to_vec();
        let mut stream = Self {
            header: Header8::parse(&config, content.start + CHECKSUM_BYTES as u64)?,
            config,
            mended: mended.map(|place| content.start + place),
            front,
            chapters: Vec::new(),
            pieces: Vec::new(),
            has_end: false,
        };
        stream.read_packets(input, content.end, end)?;
        Ok(Some(stream))
    }

    fn read_packets(&mut self, input: &mut Input<'_>, start: u64, end: u64) -> Result<()> {
        let mut offset = start;
        // Behind the start of the packet before, whose length may be the wrong one.
        let mut searched_from = start;
        while offset < end {
            let Ok((name, content)) = or_nothing(sv8::read_header(input, offset, end))? else {
                self.pieces.push(Piece::Gap(offset));
                let Some(place) = find_packet(input, searched_from, end)? else {
                    break;
                };
                (offset, searched_from) = (place, place + 1);
                continue;
            };
            let whole = offset..content.end;
            searched_from = offset + 1;
            offset = content.end;
            match name {
                SOUND => self.pieces.push(Piece::Sound(content)),
                END => {
                    self.has_end = true;
                    break;
                }
                CHAPTER => self.chapters.push(whole),
                // These lead to places that change.
                seek_table::POINTER | seek_table::TABLE => {}
                _ if self.pieces.is_empty() => self.front.push(whole),
                _ => {}
            }
        }
        Ok(())
    }

    /// Samples of a packet, all but the last one.
    pub(crate) const fn packet_samples(&self) -> u64 {
        self.header.packet_frames * FRAME_SAMPLES
    }

    /// Samples that have to be decoded for the whole stream.
    pub(crate) fn decoded(&self) -> Option<u64> {
        self.header.samples.map(|samples| samples.saturating_add(DELAY))
    }

    /// Decoded samples in front of those that are played.
    pub(crate) const fn lead(&self) -> u64 {
        self.header.silence.saturating_add(DELAY)
    }

    /// Frames of the packet with a number; the last one has only those that are needed.
    pub(crate) fn frames_of(&self, index: u64) -> u64 {
        let start = index.saturating_mul(self.packet_samples());
        let left = self.decoded().map_or(u64::MAX, |decoded| decoded.saturating_sub(start));
        left.div_ceil(FRAME_SAMPLES).min(self.header.packet_frames)
    }

    pub(crate) fn track(&self) -> Track {
        let played = self
            .header
            .samples
            .map(|samples| samples.saturating_sub(self.header.silence));
        track(Codec::Musepack8, self.config.clone(), self.header.form, played, 0)
    }

    /// The magic and the description for another length.
    pub(crate) fn render_start(&self, samples: Option<u64>, silence: u64) -> Vec<u8> {
        let config = Header8::with_length(&self.config, samples, silence);
        let mut data = sv8::MAGIC.to_vec();
        data.extend(packet_header(HEADER, (CHECKSUM_BYTES + config.len()) as u64));
        data.extend(crc32fast::hash(&config).to_be_bytes());
        data.extend(config);
        data
    }
}

/// Name and length of a packet; the length counts these bytes too.
pub(crate) fn packet_header(name: [u8; 2], content_bytes: u64) -> Vec<u8> {
    let mut header_bytes = 3;
    loop {
        let length = number(content_bytes + header_bytes);
        let found = (name.len() + length.len()) as u64;
        if found <= header_bytes {
            // A length that needs one byte less without counting it is written with a leading zero.
            let mut header = name.to_vec();
            header.extend(core::iter::repeat_n(0x80, (header_bytes - found) as usize));
            header.extend(length);
            return header;
        }
        header_bytes = found;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codecs::musepack::header::split_number;

    #[test]
    fn lengths_count_themselves() {
        for content in (0..300).chain(16_000..17_000).chain([1 << 21, (1 << 28) - 3]) {
            let header = packet_header(SOUND, content);
            let (length, rest) = split_number(&header[2..]).unwrap();
            assert!(rest.is_empty());
            assert_eq!(length, content + header.len() as u64);
        }
    }

    #[test]
    fn a_wrong_byte_of_the_description_is_put_right() {
        let config = [8, 5, 0, 0x1e, 0x19];
        let right = [&crc32fast::hash(&config).to_be_bytes()[..], &config].concat();
        for place in 0..right.len() {
            let mut wrong = right.clone();
            wrong[place] ^= 0x41;
            assert_eq!(mend(&mut wrong), Some(place as u64));
            assert_eq!(wrong, right);
        }
    }
}
