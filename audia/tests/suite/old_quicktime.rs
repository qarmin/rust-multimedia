//! Sound in old files of QuickTime, whose tables count single samples and not packets.

use std::{io::Cursor, ops::Range, time::Duration};

use audia::{
    Control, ErrorKind,
    check::{CheckOptions, Report, Verdict, check},
    cut::{CutOptions, cut},
    repair::{Outcome, RepairOptions, repair},
    tags::{self, TagEdit, TagKey, TagOptions},
};

use crate::{
    mpeg_damage::{decoded, file, frames},
    samples::samples,
};

pub(crate) const RATE: u32 = 44_100;
const FRAME_SAMPLES: u32 = 1152;
/// Of the sample, whose frames have one byte more now and then.
const FRAME_BYTES: u32 = 418;
/// Something else between the chunks.
const PICTURE: [u8; 100] = [0x55; 100];

pub(crate) fn boxed(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(body.len() + 8).unwrap();
    [&length.to_be_bytes(), &kind, body].concat()
}

pub(crate) fn numbers(kind: [u8; 4], numbers: &[u32]) -> Vec<u8> {
    let body: Vec<_> = numbers.iter().flat_map(|number| number.to_be_bytes()).collect();
    boxed(kind, &body)
}

/// The description of sound. `fields` are samples and bytes of a packet and the bytes of a frame, which only its second version has.
pub(crate) fn entry(codec: [u8; 4], channels: u8, fields: Option<[u32; 3]>) -> Vec<u8> {
    let mut entry = vec![0; 28];
    entry[7] = 1;
    entry[9] = fields.is_some().into();
    entry[17] = channels;
    entry[19] = 16;
    entry[24..].copy_from_slice(&(RATE << 16).to_be_bytes());
    for field in fields.into_iter().flatten().chain(fields.map(|_| 2)) {
        entry.extend(field.to_be_bytes());
    }
    boxed(codec, &entry)
}

/// Chunks with something else between them, and the number of samples that is told for each.
fn movie(codec: [u8; 4], channels: u8, fields: Option<[u32; 3]>, chunks: &[(&[u8], u32)]) -> Vec<u8> {
    let chunks: Vec<_> = chunks.iter().map(|&(chunk, samples)| (chunk, samples, 1)).collect();
    described(&[entry(codec, channels, fields)], &chunks)
}

/// The same with several descriptions, of which every chunk tells the number.
pub(crate) fn described(entries: &[Vec<u8>], chunks: &[(&[u8], u32, u32)]) -> Vec<u8> {
    let mut sound = Vec::new();
    let mut places = vec![0, chunks.len() as u32];
    let mut groups = vec![0, chunks.len() as u32];
    for (index, (chunk, samples, description)) in chunks.iter().enumerate() {
        places.push(sound.len() as u32 + 8);
        groups.extend([index as u32 + 1, *samples, *description]);
        sound.extend_from_slice(chunk);
        sound.extend(PICTURE);
    }
    let samples = chunks.iter().map(|(_, samples, _)| samples).sum();
    let count = u32::try_from(entries.len()).unwrap();
    let tables = [
        boxed(
            *b"stsd",
            &[&[0; 4], &count.to_be_bytes()[..], &entries.concat()].concat(),
        ),
        numbers(*b"stts", &[0, 1, samples, 1]),
        numbers(*b"stsc", &groups),
        numbers(*b"stsz", &[0, 1, samples]),
        numbers(*b"stco", &places),
    ];
    let media = [
        numbers(*b"mdhd", &[0, 0, 0, RATE, samples, 0]),
        boxed(*b"hdlr", b"\0\0\0\0mhlrsoun\0\0\0\0\0\0\0\0\0\0\0\0\0"),
        boxed(*b"minf", &boxed(*b"stbl", &tables.concat())),
    ];
    let track_header = numbers(*b"tkhd", &[[1, 0, 0, 1, 0, samples].as_slice(), &[0; 15]].concat());
    let track = boxed(*b"trak", &[track_header, boxed(*b"mdia", &media.concat())].concat());
    let header = numbers(*b"mvhd", &[[0, 0, 0, RATE, samples].as_slice(), &[0; 20]].concat());
    [boxed(*b"mdat", &sound), boxed(*b"moov", &[header, track].concat())].concat()
}

/// MP3 whose chunks have so many bytes, for each of which samples of whole frames are told.
fn mp3(sound: &[u8], frames_in_chunk: u32) -> Vec<u8> {
    let bytes = (frames_in_chunk * FRAME_BYTES) as usize;
    let chunks: Vec<_> = sound
        .chunks_exact(bytes)
        .map(|chunk| (chunk, frames_in_chunk * FRAME_SAMPLES))
        .collect();
    movie(*b"ms\0U", 2, Some([FRAME_SAMPLES, FRAME_BYTES, FRAME_BYTES]), &chunks)
}

/// The frames without the one that describes the file, several times, and where each of them is.
fn frames_of_mp3() -> (Vec<u8>, Vec<Range<usize>>) {
    let file = file("l3_128k_joint.mp3");
    let start = frames(&file)[0].start;
    let sound = file[start..].repeat(3);
    let places = frames(&sound);
    (sound, places)
}

pub(crate) fn split_mp3() -> Vec<u8> {
    mp3(&frames_of_mp3().0, 2)
}

fn checked(file: &[u8]) -> Report {
    check(file, &CheckOptions::default()).unwrap()
}

#[test]
fn frames_of_mp3_go_on_in_the_next_chunk() {
    let (sound, places) = frames_of_mp3();
    let whole = decoded(&sound).0;
    for in_chunk in [1, 2, 5] {
        let movie = mp3(&sound, in_chunk);
        let report = checked(&movie);
        assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
        let there = sound.len() / (in_chunk * FRAME_BYTES) as usize * (in_chunk * FRAME_BYTES) as usize;
        let count = places.iter().filter(|place| place.end <= there).count();
        let found = decoded(&movie).0;
        assert_eq!(found.len(), count * FRAME_SAMPLES as usize * 2);
        assert_eq!(found, whole[..found.len()], "{in_chunk} in a chunk");
    }
}

#[test]
fn parts_of_split_frames_are_joined_by_a_cut() {
    let (sound, _) = frames_of_mp3();
    let movie = mp3(&sound, 2);
    let mut part = Cursor::new(Vec::new());
    let options = CutOptions {
        start: Duration::from_millis(200),
        ..CutOptions::default()
    };
    cut(movie.as_slice(), &mut part, &options).unwrap();
    let part = part.into_inner();
    assert_eq!(checked(&part).verdict, Verdict::Intact);
    let (whole, part) = (decoded(&movie).0, decoded(&part).0);
    assert_eq!(part.len(), whole.len() - RATE as usize / 5 * 2);
    // The first frame does not have what it needs from those in front of it.
    let settled = part.len() - 8 * FRAME_SAMPLES as usize;
    assert_eq!(part[part.len() - settled..], whole[whole.len() - settled..]);
}

/// `qtmux` of GStreamer describes packets by the samples of its buffers and does not tell their bytes.
#[test]
fn a_part_of_single_samples_has_no_longer_packets() {
    const SAMPLES_IN_BUFFER: u32 = 1023;
    const IN_ENTRY: usize = 40;
    let sound: Vec<_> = (0..RATE).map(|index| (index % 251) as u8).collect();
    let movie = movie(*b"alaw", 1, Some([SAMPLES_IN_BUFFER, 0, 0]), &[(&sound, RATE)]);
    let mut part = Cursor::new(Vec::new());
    let options = CutOptions {
        start: Duration::from_millis(200),
        ..CutOptions::default()
    };
    cut(movie.as_slice(), &mut part, &options).unwrap();
    let part = part.into_inner();
    let packets = part.windows(4).rposition(|bytes| bytes == b"alaw").unwrap() + IN_ENTRY;
    let one = [1_u32, 1, 1].map(u32::to_be_bytes);
    assert_eq!(part[packets - 8..packets + 4], *one.as_flattened());
    assert_eq!(decoded(&part).0, decoded(&movie).0[RATE as usize / 5..]);
}

#[test]
fn damage_in_split_frames_is_told_and_nothing_else_is_overwritten() {
    let (sound, places) = frames_of_mp3();
    let whole = decoded(&mp3(&sound, 2)).0;
    for wrong in [places[5].start, places[5].start + 2, places[8].start + 1] {
        let mut damaged = sound.clone();
        damaged[wrong] ^= 0xf5;
        let movie = mp3(&damaged, 2);
        assert_eq!(checked(&movie).verdict, Verdict::Damaged, "{wrong}");
        let found = decoded(&movie).0;
        assert_eq!(found.len(), whole.len(), "{wrong}");
        let end = found.len() - 8 * FRAME_SAMPLES as usize;
        assert_eq!(found[end..], whole[end..], "{wrong}");
        let mut new = Cursor::new(Vec::new());
        let outcome = repair(movie.as_slice(), &mut new, &RepairOptions::default()).map(|report| report.outcome);
        if outcome.is_ok_and(|outcome| outcome == Outcome::Repaired) {
            let pictures = |file: &[u8]| file.windows(PICTURE.len()).filter(|part| **part == PICTURE).count();
            assert_eq!(pictures(new.get_ref()), pictures(&movie), "{wrong}");
            assert_eq!(checked(new.get_ref()).verdict, Verdict::Intact);
        }
    }
}

#[test]
fn a_file_that_is_cut_off_plays_to_its_end() {
    let (sound, _) = frames_of_mp3();
    let movie = mp3(&sound, 2);
    // The description stands behind the sound, so chunks are moved behind the end instead.
    let mut damaged = movie.clone();
    let table = movie.windows(4).rposition(|bytes| bytes == b"stco").unwrap();
    let last = u32::from_be_bytes(movie[table + 8..table + 12].try_into().unwrap()) as usize;
    let entry = table + 12 + (last - 1) * 4;
    damaged[entry..entry + 4].copy_from_slice(&u32::MAX.to_be_bytes());
    let report = checked(&damaged);
    assert_eq!(report.verdict, Verdict::Damaged);
    assert_eq!(report.problems.listed().len(), 1, "{report:?}");
    let (found, whole) = (decoded(&damaged).0, decoded(&movie).0);
    let start = whole.len() / last * (last - 2);
    assert_eq!(found[..start], whole[..start]);
}

#[test]
fn chunks_above_each_other_are_no_endless_sound() {
    let (sound, _) = frames_of_mp3();
    let mut movie = mp3(&sound, 1);
    let table = movie.windows(4).rposition(|bytes| bytes == b"stsc").unwrap();
    for entry in 0..5 {
        let samples = table + 16 + entry * 12;
        movie[samples..samples + 4].copy_from_slice(&0x7fff_0000_u32.to_be_bytes());
    }
    let size = movie.windows(4).rposition(|bytes| bytes == b"stsz").unwrap() + 12;
    movie[size..size + 4].fill(0xff);
    if let Ok(report) = check(movie.as_slice(), &CheckOptions::default()) {
        assert_eq!(report.verdict, Verdict::Damaged);
    }
}

#[test]
fn blocks_of_mace_are_not_missing() {
    for (codec, block_bytes) in [(*b"MAC3", 2), (*b"MAC6", 1)] {
        for channels in [1, 2] {
            let chunk = vec![0x18; 500 * block_bytes * usize::from(channels)];
            let movie = movie(codec, channels, None, &[(&chunk, 3000), (&chunk, 3000)]);
            let report = checked(&movie);
            assert_eq!(report.verdict, Verdict::Unsupported, "{report:?}");
        }
    }
}

/// The same film with its description in a stream of zlib that holds it as it is, in blocks of a few bytes.
pub(crate) fn with_packed_description(movie: &[u8]) -> Vec<u8> {
    let start = movie.windows(4).rposition(|bytes| bytes == b"moov").unwrap() - 4;
    let description = &movie[start..];
    let mut packed = (description.len() as u32).to_be_bytes().to_vec();
    packed.extend([0x78, 0x01]);
    for part in description.chunks(5000) {
        let bytes = part.len() as u16;
        packed.push(0);
        packed.extend(bytes.to_le_bytes());
        packed.extend((!bytes).to_le_bytes());
        packed.extend(part);
    }
    packed.extend([1, 0, 0, 0xff, 0xff]);
    let (low, high) = description.iter().fold((1, 0), |(low, high), &byte| {
        let low = (low + u32::from(byte)) % 65521;
        (low, (high + low) % 65521)
    });
    packed.extend((high << 16 | low).to_be_bytes());
    let inner = [boxed(*b"dcom", b"zlib"), boxed(*b"cmvd", &packed)].concat();
    [&movie[..start], &boxed(*b"moov", &boxed(*b"cmov", &inner))].concat()
}

#[test]
fn a_packed_description_is_read() {
    let (sound, _) = frames_of_mp3();
    let plain = mp3(&sound, 1);
    let movie = with_packed_description(&plain);
    let report = checked(&movie);
    assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
    assert_eq!(decoded(&movie).0, decoded(&plain).0);

    let part = |file: &[u8]| {
        let mut part = Cursor::new(Vec::new());
        let options = CutOptions {
            start: Duration::from_millis(200),
            ..CutOptions::default()
        };
        cut(file, &mut part, &options).unwrap();
        decoded(part.get_ref()).0
    };
    assert_eq!(part(&movie), part(&plain));

    assert!(
        tags::read(movie.as_slice(), &TagOptions::default())
            .unwrap()
            .list
            .is_empty()
    );
    let edit = TagEdit::default().set(TagKey::Title, "Song");
    let error = tags::plan(movie.as_slice(), &edit, &Control::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);

    let checksum = movie.len() - 1;
    let mut wrong = movie;
    wrong[checksum] ^= 1;
    assert_eq!(checked(&wrong).verdict, Verdict::Damaged);
}

#[test]
fn sound_with_a_packed_description_is_repaired() {
    let sample = samples("mp4")
        .into_iter()
        .find(|sample| sample.name == "aac_stereo.m4a");
    let plain = sample.unwrap().data;
    let middle = plain.len() / 2;
    let repaired = |mut damaged: Vec<u8>| {
        damaged[middle..middle + 40].fill(0x55);
        assert_eq!(checked(&damaged).verdict, Verdict::Damaged);
        let mut new = Cursor::new(Vec::new());
        let report = repair(damaged.as_slice(), &mut new, &RepairOptions::default()).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
        decoded(new.get_ref()).0
    };
    assert_eq!(repaired(with_packed_description(&plain)), repaired(plain));
}
