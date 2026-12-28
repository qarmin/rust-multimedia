//! The list of channels that a frame may begin with.

use super::{
    ElementId, Fault,
    adts::AdtsHeader,
    config::{self, AacConfig, Kind, Program},
};
use crate::{bits::BitReader, samples::Channels};

/// What a decoder needs of the first frame of ADTS when its header does not tell the channels.
pub(crate) fn start_of_adts(frame: &[u8]) -> Option<(Channels, &[u8])> {
    let header = AdtsHeader::parse(frame)?;
    if header.channel_configuration() != 0 {
        return None;
    }
    let config = AacConfig::of_adts_start(frame)?.ok()?;
    let program = program_of(frame.get(header.bytes()..)?)?;
    let start = frame.get(..header.bytes() + program.len())?;
    Some((config.channels(), start)).filter(|(channels, _)| channels.count() > 0)
}

/// The bytes at the start of a frame that hold the list of channels. It ends with a whole byte.
pub(super) fn program_of(body: &[u8]) -> Option<&[u8]> {
    let mut reader = BitReader::new(body);
    if !matches!(ElementId::read(&mut reader), ElementId::Program) {
        return None;
    }
    skip_program(&mut reader).ok()?;
    body.get(..reader.align())
}

pub(super) fn begins_with_single(body: &[u8]) -> bool {
    matches!(
        ElementId::read(&mut BitReader::new(body)),
        ElementId::Sound(Kind::Single)
    )
}

/// The list of channels when a frame begins with it.
pub(super) fn first_program(body: &[u8]) -> Option<Result<Program, Fault>> {
    let mut reader = BitReader::new(program_of(body)?);
    ElementId::read(&mut reader);
    Some(config::read_program(&mut reader))
}

pub(super) fn skip_program(reader: &mut BitReader<'_>) -> Result<Program, Fault> {
    let program = config::read_program(reader)?;
    skip_comment(reader);
    Ok(program)
}

/// A list of channels ends with a comment.
pub(super) fn skip_comment(reader: &mut BitReader<'_>) {
    reader.align();
    let bytes = reader.bits(8) as usize;
    reader.skip_far(8 * bytes);
}

#[cfg(all(test, feature = "repair"))]
mod tests {
    use alloc::{borrow::Cow, vec::Vec};

    use super::*;
    use crate::{
        Result,
        bits::BitWriter,
        codecs::{Decoder, aac::AacDecoder},
        media::{Codec, Packet, TimeBase, Track, TrackLabel, Trim},
        samples::{AudioBuffer, SampleFormat},
    };

    /// A block with a single channel for each of the `tags`, none of which has any bands, and a list of channels in front.
    fn block(listed: &[u32], tags: &[u32]) -> Vec<u8> {
        const SINGLE: u32 = 0;
        const PROGRAM: u32 = 5;
        const END: u32 = 7;
        let mut body = BitWriter::default();
        if !listed.is_empty() {
            body.push(PROGRAM, 3);
            // Its number, AAC-LC, 48 kHz, elements in front, none elsewhere and no ways to mix them.
            for (value, count) in [
                (0, 4),
                (1, 2),
                (3, 4),
                (listed.len() as u32, 4),
                (0, 4 + 4 + 2 + 3 + 4 + 3),
            ] {
                body.push(value, count);
            }
            for &tag in listed {
                body.push(tag, 1 + 4);
            }
            body.push(0, (body.count.next_multiple_of(8) - body.count) as u32);
            // The length of a comment.
            body.push(0, 8);
        }
        for &tag in tags {
            body.push(SINGLE, 3);
            body.push(tag, 4);
            // The gain.
            body.push(100, 8);
            // One long window without bands, and none of the three tools behind it.
            body.push(0, 11 + 3);
        }
        body.push(END, 3);
        body.bytes
    }

    fn frame(tags: &[u32]) -> Vec<u8> {
        let body = block(&[], tags);
        let mut header = BitWriter::default();
        // ADTS without a checksum, AAC-LC, 48 kHz, and no number for the channels.
        for (value, count) in [(0xfff1, 16), (1, 2), (3, 4), (0, 1), (0, 3), (0, 4)] {
            header.push(value, count);
        }
        header.push(7 + body.len() as u32, 13);
        header.push(0x7ff, 11);
        header.push(0, 2);
        [header.bytes, body].concat()
    }

    fn decoder(codec_config: &[u8]) -> Result<AacDecoder> {
        AacDecoder::new(&Track {
            id: 0,
            codec: Codec::Aac,
            sample_rate: 48_000,
            channels: Channels::STEREO,
            sample_format: SampleFormat::F32,
            time_base: TimeBase::of_samples(48_000),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: None,
            codec_config: codec_config.to_vec(),
        })
    }

    fn decode(decoder: &mut AacDecoder, data: Vec<u8>) -> Result<(Channels, usize)> {
        let packet = Packet {
            track: 0,
            data: Cow::Owned(data),
            time: None,
            duration: None,
            offset: 0,
            trim: Trim::default(),
            new_track: None,
        };
        let mut out = AudioBuffer::default();
        decoder.decode(&packet, &mut out)?;
        Ok((out.spec().channels, out.len()))
    }

    #[test]
    fn two_languages_have_no_list_of_channels() {
        let mut decoder = decoder(&[]).unwrap();
        let mut decode = |tags: &[u32]| decode(&mut decoder, frame(tags));
        assert_eq!(decode(&[0, 1]).unwrap(), (Channels::STEREO, 1024));
        assert!(decode(&[0, 1, 2]).unwrap_err().is_damage());
        assert_eq!(decode(&[0, 1]).unwrap(), (Channels::STEREO, 1024));
    }

    #[test]
    fn a_frame_may_list_other_channels() {
        const STEREO: [u8; 2] = [0x11, 0x90];
        let mut decoder = decoder(&STEREO).unwrap();
        let mut count = |data: Vec<u8>| decode(&mut decoder, data).map(|(channels, _)| channels.count());
        assert_eq!(count(block(&[], &[0])).unwrap(), 2);
        assert!(count(block(&[], &[0, 1, 2])).unwrap_err().is_damage());
        // With something behind it, it may be anything.
        let longer = [block(&[0, 1, 2], &[0, 1, 2]), Vec::from([0])].concat();
        assert!(count(longer).unwrap_err().is_damage());
        // A list of channels that are not there.
        assert!(count(block(&[0, 1, 2, 3], &[0, 1, 2])).unwrap_err().is_damage());
        assert_eq!(count(block(&[], &[0])).unwrap(), 2);
        assert_eq!(count(block(&[0, 1, 2], &[0, 1, 2])).unwrap(), 3);
        assert_eq!(count(block(&[], &[0, 1, 2])).unwrap(), 3);
    }
}
