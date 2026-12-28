//! Chained, damaged and cut files of Ogg.

use std::{io::Cursor, ops::Range};

use audia::{
    AudioReader, Control, ProblemKind, ReaderOptions,
    check::{CheckOptions, Report, Verdict, check},
    codecs, containers, decode,
    media::Track,
    probe,
    repair::{ChangeKind, DamagedSound, Outcome, Repair, RepairOptions, repair},
    tags::{self, TagEdit, TagKey, TagOptions},
};
use md5::{Digest, Md5};

use crate::samples::samples;

pub(crate) const HEADER_BYTES: usize = 27;

#[test]
fn old_flac_is_read_and_gets_tags() {
    let old = file("oggflac", "s16_old.oga");
    let new = file("oggflac", "s16_stereo.oga");
    assert_eq!(decoded(&old), decoded(&new));
    let texts = |data: &[u8]| {
        let tags = tags::read(data, &TagOptions::default()).unwrap();
        format!("{tags:?}").matches("Lavf").count()
    };
    assert_eq!(texts(&old), texts(&new));
    let edit = TagEdit::default().set(TagKey::Title, "new title");
    let control = Control::default();
    let mut out = Cursor::new(Vec::new());
    let plan = tags::plan(&old[..], &edit, &control).unwrap();
    plan.write(&old[..], &mut out, &control).unwrap();
    let tagged = out.into_inner();
    assert_eq!(decoded(&tagged), decoded(&new));
    assert_eq!(checked(&tagged).verdict, Verdict::Intact);
    let tags = tags::read(&tagged[..], &TagOptions::default()).unwrap();
    assert!(format!("{tags:?}").contains("new title"));
    assert_eq!(texts(&tagged), texts(&new));
}

pub(crate) fn file(directory: &str, name: &str) -> Vec<u8> {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

/// More than what a checksum can put right.
pub(crate) fn damage(file: &mut [u8], page: &Range<usize>) {
    file[page.end - 10] ^= 1;
    file[page.end - 40] ^= 1;
}

/// Places of the pages.
pub(crate) fn pages(file: &[u8]) -> Vec<Range<usize>> {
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

pub(crate) fn decoded(file: &[u8]) -> Vec<f32> {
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
fn decoders_of_the_application_follow_a_chain() {
    let chain = file("chain", "q3_mono.ogg");
    let options = ReaderOptions::default();
    let mut rates = Vec::new();
    let demuxer = containers::open(chain.as_slice(), &options.control).unwrap();
    let make = |track: &Track| {
        rates.push(track.sample_rate);
        codecs::open(track, &Control::default())
    };
    let mut reader = AudioReader::with_decoders(demuxer, make, &options).unwrap();
    let mut sound = Vec::new();
    while let Some(block) = reader.next_block().unwrap() {
        sound.extend_from_slice(block.samples);
    }
    drop(reader);
    assert_eq!(sound, decoded(&chain));
    assert!(
        !rates.is_empty() && rates.iter().all(|&rate| rate == 22_050),
        "{rates:?}"
    );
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

pub(crate) fn repaired(file: &[u8], options: &RepairOptions) -> (Vec<u8>, Repair) {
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

/// One page with the packets of several ones.
fn joined(pages: &[&[u8]]) -> Vec<u8> {
    let parts = pages.iter().map(|page| {
        let count = usize::from(page[HEADER_BYTES - 1]);
        page[HEADER_BYTES..].split_at(count)
    });
    let (segments, bodies): (Vec<_>, Vec<_>) = parts.unzip();
    let segments = segments.concat();
    let mut page = pages.last().unwrap()[..HEADER_BYTES].to_vec();
    page[18..22].copy_from_slice(&pages[0][18..22]);
    page[HEADER_BYTES - 1] = segments.len() as u8;
    page[22..26].fill(0);
    let mut page = [page, segments, bodies.concat()].concat();
    let sum = checksum(&page);
    page[22..26].copy_from_slice(&sum.to_le_bytes());
    page
}

#[test]
fn whole_frames_of_flac_in_a_damaged_page_stay() {
    const FRAME: usize = 512;
    let old = file("oggflac", "s16_stereo.oga");
    let sound = decoded(&old);
    let pages = pages(&old);
    let page_of = |range: Range<usize>| joined(&pages[range].iter().map(|page| &old[page.clone()]).collect::<Vec<_>>());
    // Two pages of headers and one of sound stay as they are.
    let start = pages[3].start;
    let (middle, last) = (page_of(3..6), page_of(6..9));
    // The numbers of the pages have a gap now, which is no damage.
    let file = [&old[..start], &middle, &last].concat();
    assert_eq!(decoded(&file), sound);
    let first_segment = start + HEADER_BYTES;
    for (place, lost) in [
        // In the number of the page.
        (start + 18, None),
        // In the last frame of the page, the third one.
        (start + middle.len() - 100, Some(3)),
        // In the first one.
        (first_segment + 100, Some(1)),
    ] {
        let mut damaged = file.clone();
        damaged[place] ^= 1;
        damaged[place + 1] ^= 1;
        let (new, report) = repaired(&damaged, &RepairOptions::default());
        let mut expected = sound.clone();
        if let Some(lost) = lost {
            expected[lost * FRAME * 2..(lost + 1) * FRAME * 2].fill(0.0);
        }
        assert!(decoded(&new) == expected, "{place}: {report:?}");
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

pub(crate) fn checksum(page: &[u8]) -> u32 {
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

/// One link of FLAC with the MD5 of its sound, and another number of its stream.
fn with_md5(name: &str, serial: u32) -> Vec<u8> {
    const SERIAL: usize = 14;
    const CHECKSUM: usize = 22;
    /// Behind the header of the page with one segment, that of the mapping and that of the block, in STREAMINFO.
    const MD5: usize = HEADER_BYTES + 1 + 9 + 4 + 4 + 18;
    let mut file = file("oggflac", name);
    let mut reader = AudioReader::new(file.as_slice(), &ReaderOptions::default()).unwrap();
    let mut sound = Vec::new();
    while let Some(block) = reader.next_native().unwrap() {
        block.samples.write_bytes(&mut sound);
    }
    drop(reader);
    file[MD5..MD5 + 16].copy_from_slice(&Md5::digest(&sound));
    for page in pages(&file) {
        let page = &mut file[page];
        page[SERIAL..SERIAL + 4].copy_from_slice(&serial.to_le_bytes());
        page[CHECKSUM..CHECKSUM + 4].fill(0);
        let checksum = checksum(page);
        page[CHECKSUM..CHECKSUM + 4].copy_from_slice(&checksum.to_le_bytes());
    }
    file
}

#[test]
fn every_link_has_its_own_md5() {
    let (first, second) = (with_md5("s16_stereo.oga", 1), with_md5("s24_mono.oga", 2));
    assert_eq!(checked(&first).verdict, Verdict::Intact);
    let chain = [first.clone(), second, first].concat();
    let report = checked(&chain);
    assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
}
