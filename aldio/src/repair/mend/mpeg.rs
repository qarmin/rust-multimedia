//! MP3 with the checksum that LAME and ffmpeg write over all of the music. By itself it proves no damage, because programs that change the loudness leave it as it was, but it tells which bit of a broken frame was another one.

use std::ops::Range;

use super::{Mended, Patches, wrong_bits};
use crate::{
    check::{CheckOptions, Verdict, check},
    codecs,
    containers::{self, mpeg::told_music},
    control::{Control, Stage},
    crc::Crc16,
    error::Result,
    input::Input,
    samples::AudioBuffer,
    source::Source,
};

/// Each one may mean a check of the whole file.
const MOST_PLACES: usize = 16;
/// The checksum repeats itself after 32767 bits, so in a longer place several ones would fit.
const MOST_PLACE_BYTES: u64 = 4095;
/// Enough for the description in the first frame, whatever its bit rate.
const MOST_FRAME_BYTES: usize = 1 << 12;

pub(super) fn find(source: &mut dyn Source, start: u64, control: &Control) -> Result<Patches> {
    let mut input = Input::new(Box::new(&mut *source), control.part(Stage::Mending, 0, 4));
    let Some((music, told)) = told_music(input.up_to(start, MOST_FRAME_BYTES)?) else {
        return Ok(Patches::new());
    };
    let music = start.saturating_add(music.start)..start.saturating_add(music.end);
    if music.end > input.size() {
        return Ok(Patches::new());
    }
    drop(input);
    let places = damaged_places(&mut *source, &control.part(Stage::Mending, 1, 4))?;
    if places.is_empty() || places.len() > MOST_PLACES {
        return Ok(Patches::new());
    }
    let mut input = Input::new(Box::new(&mut *source), control.part(Stage::Mending, 2, 4));
    let difference = checksum(&mut input, music.clone())? ^ told;
    let mut trials = Vec::new();
    for place in places {
        let place = place.start.max(music.start)..place.end.min(music.end);
        if place.is_empty() {
            continue;
        }
        let bits = 8 * (music.end - place.end)..8 * (music.end - place.start);
        // The checksum takes the lowest bit of a byte first.
        for bit in wrong_bits(difference.reverse_bits(), bits) {
            let offset = music.end - 1 - bit / 8;
            if let Some(&byte) = input.up_to(offset, 1)?.first() {
                trials.push(Patches::from([(offset, byte ^ 0x80 >> (bit % 8))]));
            }
        }
    }
    drop(input);
    let count = trials.len() as u64;
    for (trial, index) in trials.into_iter().zip(0..) {
        let options = CheckOptions {
            control: control.part(Stage::Mending, 3, 4).part(Stage::Mending, index, count),
            stop_early: true,
            ..CheckOptions::default()
        };
        if check(Mended::new(&mut *source, trial.clone()), &options)?.verdict == Verdict::Intact {
            return Ok(trial);
        }
    }
    Ok(Patches::new())
}

/// What lies between good frames.
fn damaged_places(source: &mut dyn Source, control: &Control) -> Result<Vec<Range<u64>>> {
    let size = source.size();
    let mut demuxer = containers::open(source, control)?;
    let Some(track) = demuxer.tracks().first().cloned() else {
        return Ok(Vec::new());
    };
    let mut decoder = codecs::open(&track, control)?;
    let mut samples = AudioBuffer::default();
    let mut places = Vec::new();
    let mut end = None;
    let mut is_damaged = false;
    loop {
        let place = match demuxer.next_packet() {
            Ok(Some(packet)) => {
                control.report(packet.offset, size);
                if decoder.decode(&packet, &mut samples).is_err() {
                    end.get_or_insert(packet.offset);
                    is_damaged = true;
                    continue;
                }
                packet.offset..packet.offset + packet.data.len() as u64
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
            && let Some(start) = end
        {
            places.push(start..place.start.max(start));
            if places.len() > MOST_PLACES {
                return Ok(places);
            }
        }
        end = Some(place.end);
    }
    if let Some(start) = end.filter(|_| is_damaged) {
        places.push(start..size);
    }
    for place in &mut places {
        place.end = place.end.min(place.start.saturating_add(MOST_PLACE_BYTES));
    }
    Ok(places)
}

/// The same as [`Crc16`], but with the lowest bit first.
fn checksum(input: &mut Input<'_>, mut music: Range<u64>) -> Result<u16> {
    const PIECE_BYTES: u64 = 1 << 16;
    let (start, size) = (music.start, music.end - music.start);
    let mut checksum = Crc16::default();
    let mut reversed = Vec::new();
    while !music.is_empty() {
        let len = (music.end - music.start).min(PIECE_BYTES);
        let data = input.exactly(music.start, len as usize, "the music")?;
        reversed.clear();
        reversed.extend(data.iter().map(|byte| byte.reverse_bits()));
        checksum.update(&reversed);
        music.start += len;
        input.control().report(music.start - start, size);
    }
    Ok(u16::from_be_bytes(checksum.to_bytes()).reverse_bits())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wrong_bits_are_found_by_the_checksum_of_lame() {
        let data: Vec<u8> = (0..3000_u32).map(|index| ((index * 151) >> 2) as u8).collect();
        let of = |data: &[u8]| {
            let mut input = Input::new(Box::new(data), Control::default());
            checksum(&mut input, 0..data.len() as u64).unwrap()
        };
        assert_eq!(of(b"123456789"), 0xbb3d);
        for (place, wrong) in [(0, 0x80), (2999, 1), (1500, 0x10)] {
            let mut damaged = data.clone();
            damaged[place] ^= wrong;
            let difference = (of(&data) ^ of(&damaged)).reverse_bits();
            let found: Vec<_> = wrong_bits(difference, 0..8 * 3000).collect();
            let [bit] = found[..] else { panic!("{found:?}") };
            assert_eq!((2999 - bit / 8, 0x80 >> (bit % 8)), (place as u64, i32::from(wrong)));
        }
    }
}
