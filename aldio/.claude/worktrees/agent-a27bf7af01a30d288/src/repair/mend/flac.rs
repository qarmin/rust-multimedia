use std::ops::Range;

use super::{Mended, Patches};
use crate::{
    check::{CheckOptions, Verdict, check},
    codecs::{
        self,
        flac::{FrameDecoder, StreamInfo},
    },
    containers,
    control::{Control, Stage},
    crc::Crc16,
    error::Result,
    input::Input,
    samples::AudioBuffer,
    source::Source,
};

/// Each one means a check of the whole file.
const MOST_TRIALS: usize = 16;
const MOST_FRAME_BYTES: u64 = 1 << 18;

/// The checksum of a frame is short, so several bits may explain it, and by chance also damage of another kind. Only the MD5 of the whole sound proves which one is right.
pub(super) fn find(source: &mut dyn Source, control: &Control) -> Result<Patches> {
    let Some((stream, frames)) = damaged_frames(source, &control.part(Stage::Mending, 0, 2))? else {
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
fn damaged_frames(source: &mut dyn Source, control: &Control) -> Result<Option<(StreamInfo, Vec<Range<u64>>)>> {
    let size = source.size();
    let mut demuxer = match containers::open(source, control) {
        Ok(demuxer) => demuxer,
        Err(error) if error.is_damage() => return Ok(None),
        Err(error) => return Err(error),
    };
    let Some(track) = demuxer.tracks().first().cloned() else {
        return Ok(None);
    };
    let stream = StreamInfo::parse(&track.codec_config, 0).ok();
    let Some(stream) = stream.filter(|_| codecs::stored_md5(&track).is_some()) else {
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
            Ok(Some(packet)) if decoder.decode(&packet, &mut samples).is_ok() => {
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
    let are_short = frames
        .iter()
        .all(|frame| frame.start < frame.end && frame.end - frame.start <= MOST_FRAME_BYTES);
    Ok(are_short.then_some((stream, frames)))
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
    for bit in wrong_bits(difference, 8 * bytes) {
        control.cancel.check()?;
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

/// Places of single wrong bits that explain a checksum, counted from the last bit.
fn wrong_bits(difference: u16, bits: usize) -> impl Iterator<Item = usize> {
    const POLYNOMIAL: u16 = 0x8005;
    let mut error = POLYNOMIAL;
    (0..bits).filter(move |_| {
        let is_found = error == difference;
        error = error << 1 ^ if error >> 15 == 0 { 0 } else { POLYNOMIAL };
        is_found
    })
}
