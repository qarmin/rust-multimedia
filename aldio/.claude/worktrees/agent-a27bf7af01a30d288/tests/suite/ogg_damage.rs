//! Chained, damaged and cut files of Ogg.

use std::{io::Cursor, ops::Range};

use aldio::{
    AudioReader, Control, ProblemKind, ReaderOptions,
    check::{CheckOptions, Report, Verdict, check},
    decode, probe,
    repair::{ChangeKind, DamagedSound, Outcome, Repair, RepairOptions, repair},
    tags::{self, TagEdit, TagKey, TagOptions},
};

use crate::samples::samples;

const HEADER_BYTES: usize = 27;

fn file(directory: &str, name: &str) -> Vec<u8> {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

/// More than what a checksum can put right.
fn damage(file: &mut [u8], page: &Range<usize>) {
    file[page.end - 10] ^= 1;
    file[page.end - 40] ^= 1;
}

/// Places of the pages.
fn pages(file: &[u8]) -> Vec<Range<usize>> {
    let mut pages = Vec::new();
    let mut start = 0;
    while start < file.len() {
        assert!(file[start..].starts_with(b"OggS"));
        let segments = &file[start + HEADER_BYTES..][..usize::from(file[start + HEADER_BYTES - 1])];
        let body: usize = segments.iter().map(|&len| usize::from(len)).sum();
        let end = start + HEADER_BYTES + segments.len() + body;
        pages.push(start..end);
        start = end;
    }
    pages
}

fn decoded(file: &[u8]) -> Vec<f32> {
    decode::<f32>(file, &ReaderOptions::default()).unwrap().samples
}

fn checked(file: &[u8]) -> Report {
    check(file, &CheckOptions::default()).unwrap()
}

#[test]
fn a_chain_is_played_as_one() {
    let chain = file("chain", "q3_mono.ogg");
    let one = decoded(&file("vorbis", "q3_mono.ogg"));
    assert_eq!(checked(&chain).verdict, Verdict::Intact);
    let both = decoded(&chain);
    let difference = both
        .iter()
        .zip(one.iter().chain(&one))
        .position(|(a, b)| a.to_bits() != b.to_bits());
    assert_eq!((both.len(), difference), (2 * one.len(), None));
    let info = probe(chain.as_slice(), &Control::default()).unwrap();
    assert_eq!(info.tracks[0].samples, Some(both.len() as u64));

    let mut reader = AudioReader::new(chain.as_slice(), &ReaderOptions::default()).unwrap();
    for target in [one.len() + 1000, 10, one.len() - 1, one.len(), both.len() - 5] {
        reader.seek(target as u64).unwrap();
        let mut rest = Vec::new();
        while let Some(block) = reader.next_block().unwrap() {
            rest.extend_from_slice(block.samples);
        }
        assert!(rest == both[target..], "seek to {target}");
    }
}

#[test]
fn every_link_of_opus_skips_its_start() {
    let one = file("opus", "narrow_mono.opus");
    let mut other = one.clone();
    for page in pages(&one) {
        let page = &mut other[page];
        page[14] ^= 1;
        page[22..26].fill(0);
        let sum = checksum(page);
        page[22..26].copy_from_slice(&sum.to_le_bytes());
    }
    let sound = decoded(&one);
    let twice = [&sound[..], &sound].concat();
    assert_eq!(decoded(&[one.clone(), other].concat()), twice);
    // The same number is not allowed, but what joining a file with itself gives.
    assert_eq!(decoded(&[&one[..], &one].concat()), twice);
}

#[test]
fn a_damaged_page_becomes_silence() {
    for (directory, name, channels) in [
        ("vorbis", "q5_stereo.ogg", 2),
        ("oggflac", "s16_stereo.oga", 2),
        ("vorbis", "q3_mono.ogg", 1),
    ] {
        let mut file = file(directory, name);
        let sound = decoded(&file);
        let pages = pages(&file);
        let page = pages[pages.len() - 3].clone();
        damage(&mut file, &page);
        let report = checked(&file);
        assert_eq!(report.problems.count(), 1, "{name}: {report:?}");
        assert_eq!(report.problems.listed()[0].offset, Some(page.start as u64));
        let found = decoded(&file);
        assert_eq!(found.len(), sound.len(), "{name}");
        let differences: Vec<_> = (0..sound.len())
            .filter(|&index| sound[index].to_bits() != found[index].to_bits())
            .collect();
        let (first, last) = (differences[0], differences[differences.len() - 1]);
        assert!(first > 0 && last < sound.len() - 1);
        assert!(found[first..=last].iter().filter(|&&value| value == 0.0).count() > (last - first) / 2);
        assert!((last - first) / channels < 3000, "{name}: {first} {last}");
    }
}

#[test]
fn a_missing_page_is_found() {
    let mut file = file("vorbis", "q5_stereo.ogg");
    let sound = decoded(&file);
    let pages = pages(&file);
    let page = pages[pages.len() - 3].clone();
    file.drain(page.clone());
    let report = checked(&file);
    assert_eq!(report.verdict, Verdict::Damaged);
    assert_eq!(report.problems.listed()[0].offset, Some(page.start as u64));
    assert_eq!(decoded(&file).len(), sound.len());
}

fn repaired(file: &[u8], options: &RepairOptions) -> (Vec<u8>, Repair) {
    let mut out = Cursor::new(Vec::new());
    let report = repair(file, &mut out, options).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    (out.into_inner(), report)
}

#[test]
fn a_damaged_page_is_replaced() {
    for (directory, name) in [
        ("vorbis", "q5_stereo.ogg"),
        ("vorbis", "q3_mono.ogg"),
        ("vorbis", "q3_surround.ogg"),
        ("opus", "wide_stereo.opus"),
        ("chain", "q3_mono.ogg"),
        ("oggflac", "s16_stereo.oga"),
    ] {
        let mut file = file(directory, name);
        let pages = pages(&file);
        let page = pages[pages.len() - 3].clone();
        damage(&mut file, &page);
        let (new, report) = repaired(&file, &RepairOptions::default());
        let silenced = report
            .changes
            .listed()
            .iter()
            .filter(|change| change.kind == ChangeKind::Silenced);
        assert_eq!(silenced.count(), 1, "{name}: {report:?}");
        let (old, new) = (decoded(&file), decoded(&new));
        assert_eq!(old.len(), new.len(), "{name}");
        let gap: Vec<_> = (0..old.len())
            .filter(|&index| old[index].to_bits() != new[index].to_bits())
            .collect();
        // Vorbis fades into the silence, and Opus out of it.
        assert!(
            directory == "opus" || gap.iter().all(|&index| old[index] == 0.0),
            "{name}"
        );
        assert_eq!(gap.is_empty(), directory == "oggflac");
    }
}

#[test]
fn missing_pages_are_replaced() {
    for (directory, name) in [
        ("vorbis", "q5_stereo.ogg"),
        ("vorbis", "q3_mono.ogg"),
        ("opus", "medium_60ms.opus"),
        ("oggflac", "s16_stereo.oga"),
    ] {
        let mut file = file(directory, name);
        let expected = decoded(&file).len();
        let pages = pages(&file);
        file.drain(pages[pages.len() - 4].start..pages[pages.len() - 3].end);
        let (new, report) = repaired(&file, &RepairOptions::default());
        assert!(
            report
                .changes
                .listed()
                .iter()
                .any(|change| change.kind == ChangeKind::Silenced)
        );
        assert_eq!(decoded(&new).len(), expected, "{name}");
    }
}

#[test]
fn pages_that_are_there_twice_are_removed() {
    for (directory, name) in [
        ("vorbis", "q5_stereo.ogg"),
        ("vorbis", "q3_mono.ogg"),
        ("opus", "wide_stereo.opus"),
        ("oggflac", "s16_stereo.oga"),
    ] {
        let whole = file(directory, name);
        let sound = decoded(&whole);
        let pages = pages(&whole);
        let last = pages.len() - 1;
        for part in [last - 2..last - 1, last - 3..last - 1, last..last + 1] {
            let bytes = pages[part.start].start..pages[part.end - 1].end;
            let mut file = whole.clone();
            file.splice(bytes.end..bytes.end, whole[bytes.clone()].iter().copied());
            let report = checked(&file);
            assert_eq!(report.verdict, Verdict::Damaged, "{name}, {part:?}");
            assert_eq!(report.problems.listed()[0].offset, Some(bytes.end as u64));
            assert_eq!(decoded(&file).len(), sound.len(), "{name}, {part:?}");
            let (new, report) = repaired(&file, &RepairOptions::default());
            // The MD5 and the length are always taken out of the description.
            let is_flac = directory == "oggflac";
            let kinds: Vec<_> = report.changes.listed().iter().map(|change| change.kind).collect();
            assert!(
                kinds.iter().all(|&kind| kind == ChangeKind::ForeignBytesRemoved
                    || is_flac && kind == ChangeKind::DescriptionRewritten),
                "{name}, {part:?}: {kinds:?}"
            );
            assert_eq!(decoded(&new), sound, "{name}, {part:?}");
        }
    }
}

#[test]
fn a_file_without_its_first_page_of_sound_can_be_repaired() {
    const HEADER_PAGES: usize = 2;
    for (directory, name) in [("vorbis", "q5_stereo.ogg"), ("opus", "wide_stereo.opus")] {
        let mut file = file(directory, name);
        let sound = decoded(&file);
        let page = pages(&file)[HEADER_PAGES].clone();
        damage(&mut file, &page);
        let report = checked(&file);
        assert_eq!(report.problems.listed()[0].offset, Some(page.start as u64), "{name}");
        let (new, report) = repaired(&file, &RepairOptions::default());
        assert_eq!(report.changes.listed()[0].kind, ChangeKind::Removed, "{name}");
        let new = decoded(&new);
        assert!(new.len() < sound.len() && new.len() > sound.len() / 2, "{name}");
    }
}

#[test]
fn a_stream_without_headers_is_removed() {
    let mut file = file("chain", "q3_mono.ogg");
    let pages = pages(&file);
    let headers = pages[pages.len() / 2 + 1].clone();
    damage(&mut file, &headers);
    let (new, report) = repaired(&file, &RepairOptions::default());
    assert_eq!(report.changes.listed().len(), 1);
    assert_eq!(new, file[..pages[pages.len() / 2].start]);
}

#[test]
fn a_damaged_page_can_be_removed() {
    let options = RepairOptions {
        damaged_sound: DamagedSound::Remove,
        ..RepairOptions::default()
    };
    for (directory, name) in [("vorbis", "q5_stereo.ogg"), ("oggflac", "s16_stereo.oga")] {
        let mut file = file(directory, name);
        let pages = pages(&file);
        let page = pages[pages.len() - 3].clone();
        damage(&mut file, &page);
        let (new, report) = repaired(&file, &options);
        assert!(
            report
                .changes
                .listed()
                .iter()
                .any(|change| change.kind == ChangeKind::Removed)
        );
        assert!(decoded(&new).len() < decoded(&file).len());
    }
}

fn checksum(page: &[u8]) -> u32 {
    page.iter().fold(0, |crc, &byte| {
        (0..8).fold(crc ^ u32::from(byte) << 24, |crc, _| {
            crc << 1 ^ if crc >> 31 == 1 { 0x04c1_1db7 } else { 0 }
        })
    })
}

#[test]
fn wrong_page_numbers_are_no_damage() {
    let mut file = file("vorbis", "q5_stereo.ogg");
    for page in pages(&file).into_iter().skip(4) {
        let page = &mut file[page];
        page[18] += 7;
        page[22..26].fill(0);
        let checksum = checksum(page).to_le_bytes();
        page[22..26].copy_from_slice(&checksum);
    }
    let report = checked(&file);
    assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
}

#[test]
fn a_cut_page_is_found() {
    let whole = file("vorbis", "q5_stereo.ogg");
    let last = pages(&whole).pop().unwrap();
    let report = checked(&whole[..last.end - 20]);
    assert_eq!(report.verdict, Verdict::Damaged);
    assert_eq!(report.problems.listed()[0].kind, ProblemKind::MissingData);
    // Recordings of streams end between two pages and without a mark.
    assert_eq!(checked(&whole[..last.start]).verdict, Verdict::Intact);
}

#[test]
fn data_behind_the_comments_of_opus_is_kept() {
    const LACING: usize = 26;
    let whole = file("opus", "narrow_mono.opus");
    let page = pages(&whole)[1].clone();
    for (data, is_kept) in [([1_u8, 7, 9], true), ([0, 7, 9], false)] {
        let mut tagged = [&whole[page.clone()], &data].concat();
        assert_eq!(tagged[LACING], 1);
        tagged[LACING + 1] += data.len() as u8;
        tagged[22..26].fill(0);
        let sum = checksum(&tagged);
        tagged[22..26].copy_from_slice(&sum.to_le_bytes());
        let file = [&whole[..page.start], &tagged, &whole[page.end..]].concat();

        let control = Control::default();
        let edit = TagEdit::default().set(TagKey::Title, "title");
        let mut out = Cursor::new(Vec::new());
        let plan = tags::plan(&file[..], &edit, &control).unwrap();
        plan.write(&file[..], &mut out, &control).unwrap();
        let new = out.into_inner();
        assert_eq!(decoded(&new), decoded(&whole));
        let new_page = pages(&new)[1].clone();
        assert_eq!(new[new_page].ends_with(&data), is_kept);
        let found = tags::read(&new[..], &TagOptions::default()).unwrap();
        assert_eq!(found.get(&TagKey::Title), Some("title"));
    }
}
