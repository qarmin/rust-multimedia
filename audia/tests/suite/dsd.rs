//! DSF and DSDIFF, made here from tones: sound, seeking, tags, cut and repair.

use std::{io::Cursor, time::Duration};

use audia::{
    AudioReader, Control, ErrorKind, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers::ContainerFormat,
    cut::{CutOptions, cut},
    decode, hash, probe,
    repair::{Outcome, RepairOptions, repair},
    tags::{self, TagEdit, TagKey, TagOptions},
};

use crate::hostile::damage;

const BIT_RATE: u32 = 2_822_400;
const RATE: u32 = BIT_RATE / 32;
/// Of DSF.
const BLOCK: usize = 4096;
const TONES: [(f64, f64); 2] = [(1000.0, 0.4), (3000.0, 0.2)];

/// A modulator of the second order.
fn bits((frequency, height): (f64, f64), count: usize) -> Vec<bool> {
    let turn = std::f64::consts::TAU * frequency / f64::from(BIT_RATE);
    let (mut first, mut second) = (0.0, 0.0);
    (0..count)
        .map(|index| {
            let wanted = height * (turn * index as f64).sin();
            let bit = second >= 0.0;
            let made = if bit { 1.0 } else { -1.0 };
            first += wanted - made;
            second += first - made;
            bit
        })
        .collect()
}

fn bytes(bits: &[bool], is_lowest_first: bool) -> Vec<u8> {
    let byte = |bits: &[bool]| {
        let places = bits.iter().enumerate();
        places.fold(0, |byte, (place, &bit)| {
            byte | u8::from(bit) << if is_lowest_first { place } else { 7 - place }
        })
    };
    bits.chunks(8).map(byte).collect()
}

/// Each tone in a channel of its own.
pub(crate) fn dsf(tones: &[(f64, f64)], count: usize) -> Vec<u8> {
    let channels: Vec<_> = tones.iter().map(|&tone| bytes(&bits(tone, count), true)).collect();
    let mut sound = Vec::new();
    for block in 0..count.div_ceil(BLOCK * 8) {
        for channel in &channels {
            let part = channel.chunks(BLOCK).nth(block).unwrap();
            sound.extend(part);
            sound.resize(sound.len() + BLOCK - part.len(), 0);
        }
    }
    let number = |number: u32| number.to_le_bytes();
    let numbers = [1, 0, tones.len() as u32, tones.len() as u32, BIT_RATE, 1].map(number);
    let size = |size: usize| (size as u64).to_le_bytes();
    let format = [
        &b"fmt "[..],
        &size(52),
        numbers.as_flattened(),
        &size(count),
        &number(BLOCK as u32),
        &number(0),
    ]
    .concat();
    let data = [&b"data"[..], &size(12 + sound.len()), &sound].concat();
    let all = 28 + format.len() + data.len();
    [&b"DSD "[..], &size(28), &size(all), &size(0), &format, &data].concat()
}

fn chunk(name: [u8; 4], body: &[u8]) -> Vec<u8> {
    let mut chunk = [&name[..], &(body.len() as u64).to_be_bytes(), body].concat();
    chunk.resize(chunk.len().next_multiple_of(2), 0);
    chunk
}

pub(crate) fn dff(tones: &[(f64, f64)], count: usize) -> Vec<u8> {
    let channels: Vec<_> = tones.iter().map(|&tone| bytes(&bits(tone, count), false)).collect();
    let sound: Vec<_> = (0..count / 8)
        .flat_map(|place| channels.iter().map(move |channel| channel[place]))
        .collect();
    let names = &b"SLFTSRGT"[..4 * tones.len()];
    let properties = [
        b"SND ".to_vec(),
        chunk(*b"FS  ", &BIT_RATE.to_be_bytes()),
        chunk(*b"CHNL", &[&(tones.len() as u16).to_be_bytes()[..], names].concat()),
        chunk(*b"CMPR", b"DSD \x0enot compressed\0"),
    ]
    .concat();
    let body = [
        b"DSD ".to_vec(),
        chunk(*b"FVER", &[1, 5, 0, 0]),
        chunk(*b"PROP", &properties),
        chunk(*b"DSD ", &sound),
    ]
    .concat();
    chunk(*b"FRM8", &body)
}

fn both(count: usize) -> [(ContainerFormat, Vec<u8>); 2] {
    [
        (ContainerFormat::Dsf, dsf(&TONES, count)),
        (ContainerFormat::Dsdiff, dff(&TONES, count)),
    ]
}

fn sound(file: &[u8]) -> Vec<f32> {
    let found = decode::<f32>(file, &ReaderOptions::default()).unwrap();
    assert_eq!(found.problems.count(), 0, "{:?}", found.problems);
    found.samples
}

#[test]
fn tones_come_back() {
    const BITS: usize = 176_416;
    /// Of the filter, in bits.
    const DELAY: f64 = 255.5;
    let [first, second] = both(BITS).map(|(format, file)| {
        let info = probe(&file[..], &Control::default()).unwrap();
        assert_eq!(info.format, format);
        let track = &info.tracks[0];
        assert_eq!((track.sample_rate, track.channels.count()), (RATE, 2));
        assert_eq!(track.samples, Some(BITS as u64 / 32));
        let report = check(&file[..], &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
        sound(&file)
    });
    assert!(first == second, "the sound differs");
    assert_eq!(first.len(), BITS / 32 * 2);
    for (channel, (frequency, height)) in TONES.into_iter().enumerate() {
        let (mut signal, mut noise) = (0.0, 0.0);
        for (index, &found) in first.iter().skip(channel).step_by(2).enumerate().skip(50) {
            let place = (index * 32 + 31) as f64 - DELAY;
            let wanted = height * (std::f64::consts::TAU * frequency * place / f64::from(BIT_RATE)).sin();
            signal += wanted * wanted;
            noise += (wanted - f64::from(found)).powi(2);
        }
        let ratio = 10.0 * (signal / noise).log10();
        assert!(ratio > 35.0, "channel {channel}: {ratio} dB");
    }
}

#[test]
fn seeking_is_exact() {
    for (format, file) in both(176_416) {
        let whole = sound(&file);
        let mut reader = AudioReader::new(&file[..], &ReaderOptions::default()).unwrap();
        for target in [2000_usize, 0, 1, 1024, 5000, 1023] {
            reader.seek(target as u64).unwrap();
            let mut rest = Vec::new();
            while let Some(block) = reader.next_block().unwrap() {
                rest.extend_from_slice(block.samples);
            }
            assert!(rest == whole[target * 2..], "{format}: {target}");
        }
    }
}

#[test]
fn tags_are_written_and_taken_away() {
    let control = Control::default();
    for (format, file) in both(32_800) {
        let sound = hash::coded(&file[..], &ReaderOptions::default()).unwrap();
        let mut last = file.clone();
        let long = "a long title ".repeat(200);
        for title in ["a title", "another", long.as_str(), "short"] {
            let edit = TagEdit::default().set(TagKey::Title, title);
            let mut out = Cursor::new(Vec::new());
            let plan = tags::plan(&last[..], &edit, &control).unwrap();
            plan.write(&last[..], &mut out, &control).unwrap();
            last = out.into_inner();
            let found = tags::read(&last[..], &TagOptions::default()).unwrap();
            assert_eq!(found.get(&TagKey::Title), Some(title), "{format}");
            assert_eq!(found.problems.count(), 0, "{format}");
            let told = match format {
                ContainerFormat::Dsf => u64::from_le_bytes(last[12..20].try_into().unwrap()),
                _ => u64::from_be_bytes(last[4..12].try_into().unwrap()) + 12,
            };
            assert_eq!(told, last.len() as u64, "{format}");
            assert!(
                hash::coded(&last[..], &ReaderOptions::default()).unwrap() == sound,
                "{format}"
            );
        }
        let edit = TagEdit::default().remove(TagKey::Title);
        let mut out = Cursor::new(Vec::new());
        let plan = tags::plan(&last[..], &edit, &control).unwrap();
        plan.write(&last[..], &mut out, &control).unwrap();
        assert!(out.into_inner() == file, "{format}");
    }
}

#[test]
fn names_in_dsdiff_follow_the_tag() {
    let control = Control::default();
    let mut file = dff(&TONES, 32_800);
    let names = [chunk(*b"DIAR", b"\0\0\0\x06artist"), chunk(*b"DITI", b"\0\0\0\x03old")];
    file.extend(chunk(*b"DIIN", &names.concat()));
    let size = file.len() as u64 - 12;
    file[4..12].copy_from_slice(&size.to_be_bytes());
    let found = tags::read(&file[..], &TagOptions::default()).unwrap();
    assert_eq!(found.get(&TagKey::Artist), Some("artist"));
    assert_eq!(found.get(&TagKey::Title), Some("old"));
    let edit = TagEdit::default().set(TagKey::Title, "a new title");
    let mut out = Cursor::new(Vec::new());
    let plan = tags::plan(&file[..], &edit, &control).unwrap();
    plan.write(&file[..], &mut out, &control).unwrap();
    let new = out.into_inner();
    assert_eq!(new[4..12], (new.len() as u64 - 12).to_be_bytes());
    let titles = new.windows(11).filter(|text| text == b"a new title").count();
    assert_eq!(titles, 2);
    let found = tags::read(&new[..], &TagOptions::default()).unwrap();
    assert_eq!(found.get(&TagKey::Title), Some("a new title"));
    assert_eq!(found.get(&TagKey::Artist), Some("artist"));
    assert_eq!(found.problems.count(), 0);
    assert!(sound(&new) == sound(&file), "the sound differs");
}

#[test]
fn a_part_keeps_the_tag() {
    let control = Control::default();
    for (format, file) in both(176_416) {
        let edit = TagEdit::default().set(TagKey::Title, "a title");
        let mut tagged = Cursor::new(Vec::new());
        let plan = tags::plan(&file[..], &edit, &control).unwrap();
        plan.write(&file[..], &mut tagged, &control).unwrap();
        let options = CutOptions {
            start: Duration::from_millis(20),
            end: Some(Duration::from_millis(40)),
            ..CutOptions::default()
        };
        let mut out = Cursor::new(Vec::new());
        let done = cut(&tagged.get_ref()[..], &mut out, &options).unwrap();
        let part = out.into_inner();
        assert!(
            done.start <= done.wanted_start && done.end >= done.wanted_end,
            "{format}: {done:?}"
        );
        let found = tags::read(&part[..], &TagOptions::default()).unwrap();
        assert_eq!(found.get(&TagKey::Title), Some("a title"), "{format}");
        let (whole, part) = (sound(&file), sound(&part));
        assert_eq!(part.len() as u64, done.samples() * 2, "{format}");
        let from = (done.start + done.unsettled) as usize * 2;
        let expected = &whole[from..done.end as usize * 2];
        assert!(part.ends_with(expected), "{format}");
    }
}

#[test]
fn files_that_were_cut_off_get_right_sizes() {
    for (format, file) in both(176_416) {
        let damaged = &file[..file.len() / 2];
        let report = check(damaged, &CheckOptions::default()).unwrap();
        assert!(report.verdict == Verdict::Damaged, "{format}: {report:?}");
        let mut out = Cursor::new(Vec::new());
        let report = repair(damaged, &mut out, &RepairOptions::default()).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired, "{format}: {report:?}");
        let repaired = sound(out.get_ref());
        assert!(!repaired.is_empty() && sound(&file).starts_with(&repaired), "{format}");
    }
}

#[test]
fn compressed_files_are_unsupported() {
    let mut file = dff(&TONES, 32_800);
    let place = file.windows(4).position(|name| name == b"CMPR").unwrap() + 12;
    file[place..place + 4].copy_from_slice(b"DST ");
    let error = probe(&file[..], &Control::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

#[test]
fn hostile_files() {
    const BITS: usize = 98_304;
    std::thread::scope(|scope| {
        scope.spawn(|| damage("mono.dsf", &dsf(&TONES[..1], BITS)));
        scope.spawn(|| damage("mono.dff", &dff(&TONES[..1], BITS)));
    });
}
