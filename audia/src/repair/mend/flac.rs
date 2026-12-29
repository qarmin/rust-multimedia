#[cfg(any(feature = "flv", feature = "matroska", feature = "mp4"))]
use std::borrow::Cow;
use std::ops::Range;

use super::{Mended, Patches, wrong_bits};
use crate::{
    check::{CheckOptions, Verdict, check},
    codecs::{
        self,
        flac::{FrameDecoder, StreamInfo},
    },
    containers::{self, Demuxer},
    control::{Control, Stage},
    crc::Crc16,
    error::Result,
    input::Input,
    media::{Codec, Track},
    samples::AudioBuffer,
    source::Source,
};

/// Each one means a check of the whole file.
const MOST_TRIALS: usize = 16;
const MOST_FRAME_BYTES: u64 = 1 << 18;

/// The checksum of a frame is short, so several bits may explain it, and by chance also damage of another kind. Only the MD5 of the whole sound proves which one is right.
pub(super) fn find(source: &mut dyn Source, control: &Control) -> Result<Patches> {
    let frames = damaged_frames(source, &control.part(Stage::Mending, 0, 2))?;
    settle(source, control, frames)
}

/// The same for a container whose tables tell where every frame is.
#[cfg(any(feature = "flv", feature = "matroska", feature = "mp4"))]
pub(super) fn find_in_packets(source: &mut dyn Source, control: &Control) -> Result<Patches> {
    let frames = damaged_packets(source, &control.part(Stage::Mending, 0, 2))?;
    settle(source, control, frames)
}

/// The description of the stream and the places of its damaged frames.
type Damaged = (StreamInfo, Vec<Range<u64>>);

/// Tries all ways to put the frames right.
fn settle(source: &mut dyn Source, control: &Control, damaged: Option<Damaged>) -> Result<Patches> {
    let Some((stream, frames)) = damaged else {
        return Ok(Patches::new());
    };
    let mut trials = vec![Patches::new()];
    for frame in frames {
        let candidates = candidates(source, control, stream, frame)?;
        if candidates.is_empty() || candidates.len() * trials.len() > MOST_TRIALS {
            return Ok(Patches::new());
        }
        let with = |(place, byte)| {
            trials.iter().map(move |trial| {
                let mut trial = trial.clone();
                trial.insert(place, byte);
                trial
            })
        };
        trials = candidates.into_iter().flat_map(with).collect();
    }
    trials.retain(|trial| !trial.is_empty());
    let count = trials.len() as u64;
    for (trial, index) in trials.into_iter().zip(0..) {
        let options = CheckOptions {
            control: control.part(Stage::Mending, 1, 2).part(Stage::Mending, index, count),
            stop_early: true,
            ..CheckOptions::default()
        };
        if check(Mended::new(&mut *source, trial.clone()), &options)?.verdict == Verdict::Intact {
            return Ok(trial);
        }
    }
    Ok(Patches::new())
}

/// Places between good frames, `None` when there are too many or the file has no MD5.
fn damaged_frames(source: &mut dyn Source, control: &Control) -> Result<Option<Damaged>> {
    let size = source.size();
    let mut demuxer = match containers::open(source, control) {
        Ok(demuxer) => demuxer,
        Err(error) if error.is_damage() => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some((track, stream)) = described(&*demuxer) else {
        return Ok(None);
    };
    let mut decoder = codecs::open(&track, control)?;
    let mut samples = AudioBuffer::default();
    let mut frames = Vec::new();
    // Behind the last good frame, and whether something was wrong since.
    let mut end = None;
    let mut is_damaged = false;
    loop {
        let packet = demuxer.next_packet();
        if let Ok(Some(packet)) = &packet {
            control.report(packet.offset, size);
        }
        let place = match packet {
            Ok(Some(packet)) if decoder.verify(&packet, &mut samples).is_ok() => {
                packet.offset..packet.offset + packet.data.len() as u64
            }
            Ok(Some(packet)) => {
                end.get_or_insert(packet.offset);
                is_damaged = true;
                continue;
            }
            Ok(None) => break,
            Err(error) if error.is_damage() => {
                end = end.or(error.offset());
                is_damaged = true;
                continue;
            }
            Err(error) => return Err(error),
        };
        if std::mem::take(&mut is_damaged)
            && let Some(end) = end
        {
            frames.push(end..place.start);
            if frames.len() > MOST_TRIALS {
                return Ok(None);
            }
        }
        end = Some(place.end);
    }
    if let Some(end) = end.filter(|_| is_damaged) {
        frames.push(end..size);
    }
    Ok(are_short(&frames).then_some((stream, frames)))
}

fn are_short(frames: &[Range<u64>]) -> bool {
    frames
        .iter()
        .all(|frame| frame.start < frame.end && frame.end - frame.start <= MOST_FRAME_BYTES)
}

/// The first track, when it is FLAC with an MD5.
fn described(demuxer: &dyn Demuxer) -> Option<(Track, StreamInfo)> {
    let track = demuxer.tracks().first().filter(|track| track.codec == Codec::Flac)?;
    codecs::stored_md5(track)?;
    let stream = StreamInfo::parse(&track.codec_config, 0).ok()?;
    Some((track.clone(), stream))
}

/// Places of the packets that cannot be decoded, `None` when there are too many, something else is wrong or the file has no MD5.
#[cfg(any(feature = "flv", feature = "matroska", feature = "mp4"))]
fn damaged_packets(source: &mut dyn Source, control: &Control) -> Result<Option<Damaged>> {
    let size = source.size();
    let mut demuxer = containers::open(source, control)?;
    let Some((track, stream)) = described(&*demuxer) else {
        return Ok(None);
    };
    let mut decoder = codecs::open(&track, control)?;
    let mut samples = AudioBuffer::default();
    let mut frames = Vec::new();
    while let Some(packet) = demuxer.next_packet()? {
        control.report(packet.offset, size);
        if packet.track != track.id || decoder.verify(&packet, &mut samples).is_ok() {
            continue;
        }
        // Bytes that the container packed are others in the file.
        if frames.len() == MOST_TRIALS || matches!(packet.data, Cow::Owned(_)) {
            return Ok(None);
        }
        frames.push(packet.offset..packet.offset + packet.data.len() as u64);
    }
    Ok(are_short(&frames).then_some((stream, frames)))
}

/// Wrong bytes of a frame with their right values that make its checksum right and its sound readable.
fn candidates(
    source: &mut dyn Source,
    control: &Control,
    stream: StreamInfo,
    place: Range<u64>,
) -> Result<Vec<(u64, u8)>> {
    let mut input = Input::new(Box::new(source), control.clone());
    let bytes = (place.end - place.start) as usize;
    let mut frame = input.exactly(place.start, bytes, "a damaged frame")?.to_vec();
    let difference = u16::from_be_bytes(Crc16::of(&frame).to_bytes());
    let mut decoder = FrameDecoder::default();
    let mut samples = AudioBuffer::default();
    let mut found = Vec::new();
    for bit in wrong_bits(difference, 0..8 * bytes as u64) {
        control.cancel.check()?;
        let bit = bit as usize;
        let index = bytes - 1 - bit / 8;
        let Some(byte) = frame.get_mut(index) else { continue };
        *byte ^= 1 << (bit % 8);
        let right = *byte;
        if decoder.decode(&frame, Some(stream.format), None, &mut samples) == Ok(bytes) {
            found.push((place.start + index as u64, right));
        }
        if let Some(byte) = frame.get_mut(index) {
            *byte ^= 1 << (bit % 8);
        }
    }
    Ok(found)
}
