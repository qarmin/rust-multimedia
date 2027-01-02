//! Ogg files with Vorbis whose headers are lost.

use std::{io::Cursor, ops::Range};

use audia::{
    AudioReader, Control, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    repair::{ChangeKind, Outcome, Reference, Repair, RepairOptions, repair},
};

use crate::samples::samples;

/// Of the first page, which only has the description of the stream.
const FIRST_PAGE: usize = 58;
const STEREO: &str = "q5_stereo.ogg";
const PAGE: &[u8] = b"OggS";

fn sample(name: &str) -> Vec<u8> {
    let sample = samples("vorbis").into_iter().find(|sample| sample.name == name);
    sample.unwrap().data
}

fn repaired(data: &[u8], references: &[&[u8]]) -> (Vec<u8>, Repair) {
    let read = |data: &&[u8]| Reference::read(*data, &Control::default()).unwrap();
    let options = RepairOptions {
        references: references.iter().map(read).collect(),
        ..RepairOptions::default()
    };
    let mut new = Cursor::new(Vec::new());
    let report = repair(data, &mut new, &options).unwrap();
    (new.into_inner(), report)
}

fn kinds(report: &Repair) -> Vec<ChangeKind> {
    report.changes.listed().iter().map(|change| change.kind).collect()
}

/// Rate, channels and samples.
fn sound(data: &[u8]) -> (u32, u16, Vec<f32>) {
    let mut reader: AudioReader<'_> = AudioReader::new(data, &ReaderOptions::default()).unwrap();
    let track = reader.track();
    let (rate, channels) = (track.sample_rate, track.channels.count());
    let mut sound = Vec::new();
    while let Some(block) = reader.next_block().unwrap() {
        sound.extend_from_slice(block.samples);
    }
    (rate, channels, sound)
}

/// Places of all pages.
fn pages(data: &[u8]) -> Vec<Range<usize>> {
    let starts: Vec<_> = data
        .windows(PAGE.len())
        .enumerate()
        .filter(|(_, bytes)| *bytes == PAGE)
        .map(|(place, _)| place)
        .collect();
    let ends = starts.iter().copied().skip(1).chain([data.len()]);
    starts
        .iter()
        .copied()
        .zip(ends)
        .map(|(start, end)| start..end)
        .collect()
}

#[test]
fn the_description_survives_a_broken_page_around_it() {
    for sample in samples("vorbis") {
        let mut data = sample.data.clone();
        data[..32].fill(0x5a);
        let (new, report) = repaired(&data, &[]);
        assert_eq!(
            (report.outcome.clone(), kinds(&report)),
            (
                Outcome::Repaired,
                vec![ChangeKind::ForeignBytesRemoved, ChangeKind::DescriptionRewritten]
            ),
            "{}",
            sample.name
        );
        assert_eq!(sound(&new), sound(&sample.data), "{}", sample.name);
    }
}

#[test]
fn the_tables_and_the_pages_tell_channels_and_blocks() {
    for sample in samples("vorbis") {
        let (new, report) = repaired(&sample.data[FIRST_PAGE..], &[]);
        assert_eq!(report.outcome, Outcome::Improved, "{}", sample.name);
        assert_eq!(kinds(&report), [ChangeKind::DescriptionGuessed], "{}", sample.name);
        assert_eq!(
            check(new.as_slice(), &CheckOptions::default()).unwrap().verdict,
            Verdict::Intact
        );
        let (_, channels, samples) = sound(&new);
        let (_, right_channels, right) = sound(&sample.data);
        assert_eq!(channels, right_channels, "{}", sample.name);
        assert_eq!(samples, right, "{}", sample.name);
    }
}

#[test]
fn a_reference_has_the_tables_and_the_rate() {
    let whole = sample(STEREO);
    let others = ["q3_surround.ogg", "q3_mono.ogg", STEREO].map(sample);
    let references: Vec<_> = others.iter().map(Vec::as_slice).collect();
    let (rate, channels, right) = sound(&whole);
    // the first page, and all headers with the start of the sound
    let pages = pages(&whole);
    let (new, report) = repaired(&whole[FIRST_PAGE..], &references);
    assert_eq!(report.outcome, Outcome::Repaired);
    assert_eq!(sound(&new), (rate, channels, right.clone()));
    let data = &whole[pages[pages.len() - 3].start - 100..];
    let (new, report) = repaired(data, &references);
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    let (new_rate, new_channels, samples) = sound(&new);
    assert_eq!((new_rate, new_channels), (rate, channels));
    assert!(samples.len() > 2048 && right.ends_with(&samples[2048..]));
}

/// As when a disk lost the first blocks, which are more than the longest page.
#[test]
fn a_long_lost_start_is_passed_over() {
    const LOST: usize = 100_000;
    let whole = sample(STEREO);
    let rest = &whole[pages(&whole)[2].start..];
    let (expected, _) = repaired(rest, &[&whole]);
    let (new, report) = repaired(&[&vec![0; LOST], rest].concat(), &[&whole]);
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    assert_eq!(sound(&new), sound(&expected));
}

#[test]
fn without_tables_nothing_is_written() {
    let whole = sample(STEREO);
    let pages = pages(&whole);
    let data = &whole[pages[2].start..];
    let surround = sample("q3_surround.ogg");
    for references in [vec![], vec![surround.as_slice()]] {
        let (_, report) = repaired(data, &references);
        assert!(!report.outcome.is_written(), "{report:?}");
    }
}

/// Never a panic, and nothing is whole that is not.
#[test]
fn damaged_headers_do_no_harm() {
    let mut state = 7_u32;
    let mut next = move || {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (state >> 8) as usize
    };
    let whole = sample(STEREO);
    let reference = sample("q3_surround.ogg");
    for round in 0..300 {
        let mut data = whole[if round % 2 == 0 { FIRST_PAGE } else { 0 }..].to_vec();
        for _ in 0..4 {
            let place = next() % 4000.min(data.len());
            data[place] = next() as u8;
        }
        let (_, report) = repaired(&data, &[&reference]);
        assert!(report.after.is_none_or(|after| after.tracks.len() <= 1));
    }
}
