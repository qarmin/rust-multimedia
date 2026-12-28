//! Files of nothing but frames of GSM 06.10 (`.gsm`), as Asterisk and `toast` write them. Only the first four bits of each frame are known.

pub(crate) mod shifted;

use alloc::{boxed::Box, format, vec::Vec};

use self::shifted::{ShiftedDemuxer, find_pieces};
use super::{
    ContainerFormat, Demuxer,
    blocks::{BlockDemuxer, BlockFile, BlockFormat},
};
use crate::{
    error::{Error, Result},
    input::Input,
    media::{Codec, Endian, GsmPacking, TimeBase, Track, TrackLabel},
    problem::{Problem, Problems},
    samples::{Channels, SampleFormat},
};

pub(crate) const PACKING: GsmPacking = GsmPacking::Bytes33;
pub(crate) const SAMPLE_RATE: u32 = 8000;
const MARK: u8 = 0xd;
/// Texts in Cyrillic letters have the mark in every second byte, so a few frames prove nothing.
const SURE_FRAMES: usize = 20;
/// Of so many frames one may have a damaged mark.
const FRAMES_PER_FAULT: usize = 16;

/// Whether a frame may begin here.
pub(crate) fn has_mark(data: &[u8]) -> bool {
    data.first().is_some_and(|byte| byte >> 4 == MARK)
}

pub(super) fn is_start(start: &[u8]) -> bool {
    let (frames, _) = start.as_chunks::<{ PACKING.packet_bytes() as usize }>();
    let Some(&first) = start.first() else {
        return false;
    };
    let count = frames.len();
    let faults = frames.iter().filter(|frame| !has_mark(*frame));
    // Silence in A-law is the same byte again and again, which may look like the mark.
    count >= SURE_FRAMES && faults.count() * FRAMES_PER_FAULT <= count && start.iter().any(|&byte| byte != first)
}

pub(super) fn open(mut input: Input<'_>, start: u64) -> Result<Box<dyn Demuxer + '_>> {
    let mut problems = Problems::default();
    let file = read(&input, start, &mut problems);
    // The marks of a healthy file are not looked at. A gap hardly ever has the length of whole frames.
    if file.missing_bytes > 0
        && let Some(pieces) = find_pieces(&mut input, start)?
    {
        let end = pieces.last().map_or(start, |last| last.place.end);
        if end == input.size() {
            problems = Problems::default();
        }
        let track = Track {
            id: 0,
            codec: file.format.codec,
            sample_rate: SAMPLE_RATE,
            channels: file.format.channels,
            sample_format: SampleFormat::I16,
            time_base: TimeBase::of_samples(SAMPLE_RATE),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: Some(file.bytes),
            codec_config: Vec::new(),
        };
        return Ok(Box::new(ShiftedDemuxer::new(input, track, pieces, problems)));
    }
    Ok(Box::new(BlockDemuxer::new(input, file, problems)))
}

pub(super) fn read(input: &Input<'_>, start: u64, problems: &mut Problems) -> BlockFile {
    let frame_bytes = u64::from(PACKING.packet_bytes());
    let bytes = input.size().saturating_sub(start);
    let missing_bytes = bytes.next_multiple_of(frame_bytes) - bytes;
    if missing_bytes > 0 {
        let message = format!("{missing_bytes} of {frame_bytes} bytes of the last frame are missing");
        problems.push(Problem::of_container(&Error::truncated(message, input.size())));
    }
    BlockFile {
        container: ContainerFormat::Gsm,
        format: BlockFormat {
            codec: Codec::Gsm(PACKING),
            sample_rate: SAMPLE_RATE,
            channels: Channels::new(1),
            block_bytes: PACKING.packet_bytes(),
            codec_config: Vec::new(),
        },
        start,
        bytes,
        missing_bytes,
        endian: Endian::Big,
        alignment: 1,
        sizes: Vec::new(),
        told_samples: None,
    }
}

#[cfg(test)]
mod tests {
    use alloc::string::String;

    use super::*;

    fn frames(count: u8) -> Vec<u8> {
        (0..count)
            .flat_map(|index| {
                let mut frame = [index; 33];
                frame[0] = MARK << 4 | index & 0xf;
                frame
            })
            .collect()
    }

    #[test]
    fn frames_are_told_from_other_bytes() {
        let mut data = frames(30);
        assert!(is_start(&data));
        assert!(!is_start(&data[..33 * (SURE_FRAMES - 1)]));
        assert!(!is_start(&data[1..]));
        data[33] = 0;
        assert!(is_start(&data));
        data[66] = 0;
        assert!(!is_start(&data));
        assert!(!is_start(&[0xd5; 5000]));
        assert!(!is_start(&[]));
        let text: String = "\u{442}\u{435}\u{43a}\u{441}\u{442}\u{44b} ".repeat(200);
        assert!(!is_start(text.as_bytes()));
    }
}
