//! Tracks of MP4 and QuickTime whose chunks have several descriptions.

use std::{io::Cursor, time::Duration};

use audia::{
    AudioReader, ErrorKind, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    cut::{CutOptions, cut},
    media::Codec,
    repair::{Outcome, RepairOptions, repair},
};

use crate::{
    mpeg_damage::decoded,
    old_quicktime::{RATE, described, entry},
    samples::samples,
};

const PCM: [u8; 4] = *b"sowt";
const BLOCK_SAMPLES: usize = 64;
/// Of one channel.
const BLOCK_BYTES: usize = 34;
const LEN: usize = 6400;

fn wave(samples: usize, step: usize) -> Vec<i16> {
    (0..samples).map(|index| (index * step % 20_000) as i16).collect()
}

fn bytes_of(samples: &[i16]) -> Vec<u8> {
    samples.iter().flat_map(|sample| sample.to_le_bytes()).collect()
}

/// One channel, then two, then blocks of silent ADPCM, then one channel again.
pub(crate) fn changing() -> Vec<u8> {
    let entries = [
        entry(PCM, 1, None),
        entry(PCM, 2, None),
        entry(PCM, 1, None),
        entry(*b"ima4", 2, None),
    ];
    let (mono, stereo) = (bytes_of(&wave(LEN, 7)), bytes_of(&wave(2 * LEN, 3)));
    let silence = vec![0; LEN / BLOCK_SAMPLES * 2 * BLOCK_BYTES];
    let len = LEN as u32;
    described(
        &entries,
        &[(&mono, len, 1), (&stereo, len, 2), (&silence, len, 4), (&mono, len, 3)],
    )
}

/// The channels and samples of every part with other channels, from `start` on.
fn parts(file: &[u8], start: Duration) -> Vec<(u16, Vec<i16>)> {
    let mut reader = AudioReader::new(file, &ReaderOptions::default())
        .unwrap()
        .into_samples::<i16>();
    reader.seek_to_time(start).unwrap();
    let mut parts: Vec<(u16, Vec<i16>)> = Vec::new();
    while let Some(block) = reader.next_block().unwrap() {
        let channels = block.spec.channels.count();
        match parts.last_mut() {
            Some((last, samples)) if *last == channels => samples.extend(block.samples),
            _ => parts.push((channels, block.samples.to_vec())),
        }
    }
    assert!(reader.problems().is_empty());
    parts
}

/// Samples in 10 ms, so that times are exact.
const STEP: usize = RATE as usize / 100;
/// Places inside of the second chunk.
const START: usize = 15 * STEP;
const END: usize = 28 * STEP;

const fn time_of(samples: usize) -> Duration {
    Duration::from_millis((samples / STEP * 10) as u64)
}

#[test]
fn every_chunk_is_played_as_its_own_description_tells() {
    let file = changing();
    let report = check(file.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
    assert_eq!(report.tracks[0].samples, Some(4 * LEN as u64));
    let silent = [wave(2 * LEN, 3), vec![0; 2 * LEN]].concat();
    let whole = [(1, wave(LEN, 7)), (2, silent.clone()), (1, wave(LEN, 7))];
    assert_eq!(parts(&file, Duration::ZERO), whole);
    let late = [(2, silent[2 * (START - LEN)..].to_vec()), (1, wave(LEN, 7))];
    assert_eq!(parts(&file, time_of(START)), late);
}

#[test]
fn a_cut_keeps_the_description_of_its_part() {
    let file = changing();
    let cut_out = |start: usize, end: usize| {
        let mut part = Cursor::new(Vec::new());
        let options = CutOptions {
            start: time_of(start),
            end: Some(time_of(end)),
            ..CutOptions::default()
        };
        cut(file.as_slice(), &mut part, &options).map(|_| part.into_inner())
    };
    let part = cut_out(START, END).unwrap();
    let report = check(part.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
    let expected = wave(2 * LEN, 3)[2 * (START - LEN)..2 * (END - LEN)].to_vec();
    assert_eq!(parts(&part, Duration::ZERO), [(2, expected)]);
    let error = cut_out(STEP, START).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

#[test]
fn equal_descriptions_are_one() {
    let sound = bytes_of(&wave(LEN, 7));
    let len = LEN as u32;
    let twice = [entry(PCM, 1, None), entry(PCM, 1, None)];
    // The last number has no description.
    let file = described(&twice, &[(&sound, len, 2), (&sound, len, 1), (&sound, len, 7)]);
    let mut part = Cursor::new(Vec::new());
    cut(file.as_slice(), &mut part, &CutOptions::default()).unwrap();
    let expected = [(1, wave(LEN, 7).repeat(3))];
    assert_eq!(parts(&file, Duration::ZERO), expected);
    assert_eq!(parts(part.get_ref(), Duration::ZERO), expected);
}

#[test]
fn only_a_description_that_is_used_matters() {
    let sound = bytes_of(&wave(LEN, 7));
    let len = LEN as u32;
    let broken = entry(PCM, 1, None)[..12].to_vec();
    let broken = [&12_u32.to_be_bytes(), &broken[4..]].concat();
    let entries = [entry(PCM, 1, None), broken];
    let verdict = |second| {
        let file = described(&entries, &[(&sound, len, 1), (&sound, len, second)]);
        check(file.as_slice(), &CheckOptions::default()).unwrap().verdict
    };
    assert_eq!(verdict(1), Verdict::Intact);
    assert_eq!(verdict(2), Verdict::Unsupported);
}

#[test]
fn a_repair_does_not_mix_descriptions_up() {
    let mut file = changing();
    // The last place in the table of chunks leads behind the end.
    let table = file.windows(4).rposition(|name| name == b"stco").unwrap();
    file[table + 24..table + 28].copy_from_slice(&u32::MAX.to_be_bytes());
    let verdict = check(file.as_slice(), &CheckOptions::default()).unwrap().verdict;
    assert_eq!(verdict, Verdict::Damaged);
    let mut new = Cursor::new(Vec::new());
    let report = repair(file.as_slice(), &mut new, &RepairOptions::default()).unwrap();
    assert!(matches!(report.outcome, Outcome::Unsupported(_)), "{report:?}");
}

/// Silence in the place of a damaged packet waits for the next one, which may count its samples at another rate.
#[test]
fn silence_in_front_of_a_new_rate_keeps_its_place() {
    const RATE_PLACE: usize = 32;
    let mut slow = entry(PCM, 1, None);
    slow[RATE_PLACE..RATE_PLACE + 4].copy_from_slice(&((RATE / 2) << 16).to_be_bytes());
    let mut blocks = vec![0; LEN / BLOCK_SAMPLES * BLOCK_BYTES];
    let last = blocks.len() - BLOCK_BYTES;
    blocks[last..last + 2].fill(u8::MAX);
    let sound = bytes_of(&wave(LEN, 7));
    let len = LEN as u32;
    let file = described(
        &[entry(*b"ima4", 1, None), slow],
        &[(&blocks, len, 1), (&sound, len, 2)],
    );
    for conceal in [false, true] {
        let options = ReaderOptions {
            conceal,
            ..ReaderOptions::default()
        };
        let mut reader = AudioReader::new(file.as_slice(), &options).unwrap();
        let mut found: Vec<(u32, u64, usize)> = Vec::new();
        while let Some(block) = reader.next_block().unwrap() {
            let rate = block.spec.sample_rate;
            match found.last_mut() {
                Some((last, start, len)) if *last == rate => {
                    assert_eq!(block.position, *start + *len as u64);
                    *len += block.samples.len();
                }
                _ => found.push((rate, block.position, block.samples.len())),
            }
        }
        assert!(!reader.problems().is_empty());
        assert_eq!(found, [(RATE, 0, LEN), (RATE / 2, LEN as u64 / 2, LEN)], "{conceal}");
    }
}

/// Puts another description in front of that of the sound, which only the defaults of fragments name.
fn with_unused_description(file: &[u8]) -> Vec<u8> {
    let place = |name: &[u8; 4]| file.windows(4).position(|part| part == name).unwrap();
    let other = entry(PCM, 1, None);
    let mut new = file.to_vec();
    for name in [b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd"] {
        let size = place(name) - 4;
        let old = u32::from_be_bytes(new[size..size + 4].try_into().unwrap());
        new[size..size + 4].copy_from_slice(&(old + other.len() as u32).to_be_bytes());
    }
    let descriptions = place(b"stsd") + 4;
    new[descriptions + 7] = 2;
    let default = place(b"trex") + 4 + 8;
    new[default + 3] = 2;
    new.splice(descriptions + 8..descriptions + 8, other);
    new
}

#[test]
fn fragments_tell_their_description() {
    let sample = samples("mp4")
        .into_iter()
        .find(|sample| sample.name == "aac_fragments.m4a");
    let plain = sample.unwrap().data;
    let file = with_unused_description(&plain);
    let report = check(file.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
    assert_eq!(report.tracks[0].codec, Codec::Aac);
    assert_eq!(decoded(&file).0, decoded(&plain).0);
    let mut part = Cursor::new(Vec::new());
    cut(file.as_slice(), &mut part, &CutOptions::default()).unwrap();
    assert_eq!(decoded(part.get_ref()).0, decoded(&plain).0);
}
