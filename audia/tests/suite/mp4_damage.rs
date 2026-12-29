//! Damaged and cut files of MP4.

use std::{io::Cursor, time::Duration};

use audia::{
    ProblemKind, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    cut::{CutOptions, cut},
    decode,
    repair::{ChangeKind, Outcome, RepairOptions, repair},
};

use crate::{
    mpeg_damage::{decoded, frames},
    samples::samples,
};

fn file(directory: &str, name: &str) -> Vec<u8> {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

#[test]
fn damaged_packets_become_silent_in_their_place() {
    for (directory, name) in [
        ("mp4", "aac_stereo.m4a"),
        ("mp4", "aac_mono_8000.m4a"),
        ("mp4", "he_v2.m4a"),
        ("m4a", "alac_s16_stereo.m4a"),
        ("m4a", "alac_s24_surround.m4a"),
    ] {
        let whole = file(directory, name);
        let packets = frames(&whole);
        let (sound, _) = decoded(&whole);
        // The last one of ALAC is shorter than the others.
        for index in [0, packets.len() / 2, packets.len() - 1] {
            let mut file = whole.clone();
            file[packets[index].clone()].fill(0xff);
            assert_eq!(
                check(file.as_slice(), &CheckOptions::default()).unwrap().verdict,
                Verdict::Damaged
            );
            let mut new = Cursor::new(Vec::new());
            let report = repair(file.as_slice(), &mut new, &RepairOptions::default()).unwrap();
            assert_eq!(report.outcome, Outcome::Repaired, "{name} {index}: {report:?}");
            let changes = report.changes.listed();
            assert_eq!((changes.len(), changes[0].kind), (1, ChangeKind::Silenced));
            assert_eq!(new.get_ref().len(), whole.len());
            let (found, problems) = decoded(new.get_ref());
            assert!(problems.is_empty());
            assert_eq!(found.len(), sound.len(), "{name}");
            if directory == "m4a" {
                assert_eq!(found, decoded(&file).0, "{name} {index}");
            }
        }
    }
}

#[test]
fn a_cut_file_plays_to_its_end() {
    // Its description stands in front of the sound.
    let whole = file("mp4", "aac_mono_8000.m4a");
    let packets = frames(&whole);
    let (sound, _) = decoded(&whole);
    let cut = &whole[..packets[3].end - 1];
    let (found, problems) = decoded(cut);
    assert_eq!(problems.len(), 1);
    assert_eq!(problems[0].kind, ProblemKind::MissingData);
    assert!(!found.is_empty() && found[..] == sound[..found.len()]);
}

#[test]
fn a_file_without_its_description_is_damaged() {
    let whole = file("mp4", "aac_stereo.m4a");
    let end = frames(&whole).last().unwrap().end;
    let report = check(&whole[..end], &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
}

/// The file with another body in the first box of a name inside of the only track. The sound comes first, so no place of it changes.
fn with_table(whole: &[u8], path: &[&[u8]], body: &[u8]) -> Vec<u8> {
    let place_of = |name: &[u8]| whole.windows(name.len()).position(|bytes| bytes == name).unwrap() - 4;
    let size_at = |place: usize| u32::from_be_bytes(whole[place..place + 4].try_into().unwrap()) as usize;
    let table = place_of(path.last().unwrap());
    let mut new = [&whole[..table + 8], body, &whole[table + size_at(table)..]].concat();
    let grown = new.len() - whole.len();
    for name in [&b"moov"[..], b"trak", b"mdia", b"minf"].iter().chain(path) {
        let place = place_of(name);
        let size = (size_at(place) + grown) as u32;
        new[place..place + 4].copy_from_slice(&size.to_be_bytes());
    }
    new
}

/// Programs that copy a stream write how far apart its packets came.
#[test]
fn wavering_times_are_no_gaps() {
    const STEPS: [u32; 10] = [1024, 1013, 1059, 986, 1062, 1025, 1000, 1023, 1024, 628];
    let whole = file("mp4", "aac_stereo.m4a");
    let mut body = [[0; 4], (STEPS.len() as u32).to_be_bytes()].concat();
    body.extend(
        STEPS
            .iter()
            .flat_map(|step| [1_u32.to_be_bytes(), step.to_be_bytes()].concat()),
    );
    let wavering = with_table(&whole, &[b"stbl", b"stts"], &body);
    let options = ReaderOptions::default();
    let expected = decode::<f32>(&*whole, &options).unwrap().samples;
    assert_eq!(expected, decode::<f32>(&*wavering, &options).unwrap().samples);

    let mut part = Cursor::new(Vec::new());
    let options = CutOptions {
        start: Duration::from_millis(50),
        ..CutOptions::default()
    };
    cut(&*wavering, &mut part, &options).unwrap();
}

/// A part begins at the same sound wherever it lies in a group.
#[test]
fn times_in_groups_are_no_gaps() {
    const ENTRIES: [[u32; 2]; 5] = [[1, 1024], [5, 960], [1, 1344], [2, 1024], [1, 628]];
    let whole = file("mp4", "aac_stereo.m4a");
    let numbers = [0, ENTRIES.len() as u32]
        .into_iter()
        .chain(ENTRIES.into_iter().flatten());
    let body: Vec<u8> = numbers.flat_map(u32::to_be_bytes).collect();
    let grouped = with_table(&whole, &[b"stbl", b"stts"], &body);
    assert!(decoded(&whole).0 == decoded(&grouped).0);
    for start in (0..200).step_by(17) {
        let options = CutOptions {
            start: Duration::from_millis(start),
            ..CutOptions::default()
        };
        let part_of = |file: &[u8]| {
            let mut part = Cursor::new(Vec::new());
            cut(file, &mut part, &options).unwrap();
            decoded(&part.into_inner()).0
        };
        assert!(part_of(&whole) == part_of(&grouped), "from {start} ms");
    }
}

fn renamed(whole: &[u8], old: [u8; 4], new: [u8; 4]) -> Vec<u8> {
    let place = whole.windows(4).position(|bytes| bytes == old).unwrap();
    let mut file = whole.to_vec();
    file[place..place + 4].copy_from_slice(&new);
    file
}

/// QuickTime of cameras begins with notes, and others with a picture.
#[test]
fn boxes_in_front_of_the_sound_are_passed() {
    let whole = file("mp4", "aac_stereo.m4a");
    for name in [*b"skip", *b"pnot", *b"free"] {
        let report = check(renamed(&whole, *b"ftyp", name).as_slice(), &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
    }
}

#[test]
fn sound_in_another_file_is_no_damage() {
    let whole = file("mp4", "aac_stereo.m4a");
    let body = [
        &[0, 0, 0, 0, 0, 0, 0, 1, 0, 0, 0, 21][..],
        b"url ",
        &[0; 4],
        b"other.mov",
    ]
    .concat();
    let report = check(
        with_table(&whole, &[b"dinf", b"dref"], &body).as_slice(),
        &CheckOptions::default(),
    );
    let report = report.unwrap();
    assert_eq!(report.verdict, Verdict::Unsupported, "{report:?}");
}

/// The table counts samples, of which many share a block.
#[test]
fn blocks_of_an_unknown_codec_are_not_missing() {
    let known = file("adpcm", "quicktime_stereo.mov");
    let unknown = renamed(&known, *b"ima4", *b"QDM2");
    let report = check(unknown.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Unsupported, "{report:?}");
    assert_eq!(frames(&unknown).last().unwrap().end, frames(&known).last().unwrap().end);
}

fn boxed(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
    let length = u32::try_from(body.len() + 8).unwrap();
    [&length.to_be_bytes(), &kind, body].concat()
}

/// Final Cut Pro leaves a track without any table for every channel that nothing was recorded on.
#[test]
fn tracks_that_an_editor_left_empty_are_no_damage() {
    const TICKS: u32 = 48000;
    let file = file("m4a", "pcm_s16be.mov");
    let sound = decoded(&file).0;
    let movie = file.windows(4).rposition(|bytes| bytes == b"moov").unwrap() - 4;
    let length = u32::from_be_bytes(file[movie..movie + 4].try_into().unwrap());
    assert_eq!(
        movie + length as usize,
        file.len(),
        "the sample has to end with its description"
    );
    let empty = |length: u32| {
        let header = boxed(
            *b"mdhd",
            &[&[0; 12], &TICKS.to_be_bytes()[..], &length.to_be_bytes(), &[0; 4]].concat(),
        );
        let handler = boxed(*b"hdlr", &[&[0; 4], b"mhlrsoun".as_slice(), &[0; 13]].concat());
        let tables = boxed(*b"minf", &boxed(*b"stbl", &[]));
        boxed(*b"trak", &boxed(*b"mdia", &[header, handler, tables].concat()))
    };
    for (told, verdict) in [(0, Verdict::Intact), (TICKS, Verdict::Damaged)] {
        let track = empty(told);
        let mut new = file.clone();
        new.extend_from_slice(&track);
        let length = length + u32::try_from(track.len()).unwrap();
        new[movie..movie + 4].copy_from_slice(&length.to_be_bytes());
        let report = check(new.as_slice(), &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, verdict, "{report:?}");
        if verdict == Verdict::Intact {
            assert_eq!(decoded(&new).0, sound);
        }
    }
}

/// `mp4mux` of GStreamer makes the description of AC-3 longer after the first fragment stands behind it.
#[test]
fn a_description_over_the_header_of_the_first_fragment() {
    const GROWN: usize = 11;
    let whole = file("mp4", "aac_fragments.m4a");
    let place = |name: &[u8]| whole.windows(name.len()).position(|bytes| bytes == name).unwrap() - 4;
    let (movie, fragment, end) = (place(b"moov"), place(b"moof"), place(b"mfra"));
    let size = u32::from_be_bytes(whole[movie..movie + 4].try_into().unwrap()) as usize;
    let mut data = [&whole[..movie + size], &whole[fragment..end]].concat();
    let (sound, problems) = decoded(&data);
    assert!(problems.is_empty(), "{problems:?}");

    data[movie..movie + 4].copy_from_slice(&((size + GROWN) as u32).to_be_bytes());
    let free = [&(GROWN as u32).to_be_bytes()[..], b"free", &[0; 3]].concat();
    data[movie + size..movie + size + GROWN].copy_from_slice(&free);
    let report = check(data.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
    assert!(decoded(&data).0 == sound);
    let mut new = Cursor::new(Vec::new());
    let report = repair(data.as_slice(), &mut new, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    let (found, problems) = decoded(new.get_ref());
    assert!(problems.is_empty() && found == sound);
}
