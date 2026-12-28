//! Files whose first part is missing, and whole ones behind something else, which look much the same.

use std::io::Cursor;

use aldio::{
    AudioReader, ReaderOptions,
    check::{CheckOptions, Report, Verdict, check},
    repair::{ChangeKind, Outcome, RepairOptions, repair},
};

use crate::samples::{LOSSLESS, LOSSY, samples};

const TS_PACKET_BYTES: usize = 188;

const EVERY_KIND: [&str; 2] = ["flv", "unsupported"];

fn checked(data: &[u8]) -> Report {
    check(data, &CheckOptions::default()).unwrap()
}

fn data_of(directory: &str, name: &str) -> Vec<u8> {
    let sample = samples(directory).into_iter().find(|sample| sample.name == name);
    sample.unwrap().data
}

fn sound(data: &[u8]) -> Vec<f32> {
    let mut reader: AudioReader<'_> = AudioReader::new(data, &ReaderOptions::default()).unwrap();
    let mut sound = Vec::new();
    while let Some(block) = reader.next_block().unwrap() {
        sound.extend_from_slice(block.samples);
    }
    sound
}

fn repaired(data: &[u8]) -> (Vec<u8>, Vec<ChangeKind>) {
    let mut new = Cursor::new(Vec::new());
    let report = repair(data, &mut new, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    let new = new.into_inner();
    assert_eq!(checked(&new).verdict, Verdict::Intact);
    let kinds = report.changes.listed().iter().map(|change| change.kind).collect();
    (new, kinds)
}

#[test]
fn a_whole_file_behind_something_else_is_never_damaged() {
    let fronts: [&[u8]; 6] = [
        b"0123456789",
        &[b'*'; 500],
        b"PK\x03\x04\x0a\0\0\0\0\0stored in an archive",
        b"\xff\xd8\xff\xe0 a picture",
        b"\x89PNG\r\n\x1a\n a small one in front of a stream",
        &[&b"song"[..], &[0; 253], b"ustar\x0000", &[0; 247]].concat(),
    ];
    for directory in LOSSLESS.iter().chain(&LOSSY).chain(&EVERY_KIND) {
        for sample in samples(directory) {
            // What precedes the first frame of a piece of a stream may be the rest of another one.
            if checked(&sample.data).verdict == Verdict::Damaged || sample.name == "s16_piece_of_stream.flac" {
                continue;
            }
            for front in fronts {
                let report = checked(&[front, &sample.data].concat());
                let front = String::from_utf8_lossy(&front[..8]);
                assert_ne!(
                    report.verdict,
                    Verdict::Damaged,
                    "{directory}/{} behind {front}: {report:?}",
                    sample.name
                );
            }
        }
    }
}

#[test]
fn a_lost_start_is_noticed() {
    let files = [
        ("flac", "s16_stereo.flac"),
        ("flac", "s16_mono_fixed.flac"),
        ("wavpack", "stereo.wv"),
        ("wavpack", "surround.wv"),
        ("oggflac", "s16_stereo.oga"),
        ("opus", "wide_stereo.opus"),
        ("vorbis", "q5_stereo.ogg"),
        ("mpegts", "aac.ts"),
        ("mpegts", "ac3.m2ts"),
        ("caf", "alac_s16_stereo.caf"),
        ("adpcm", "adx_stereo.adx"),
    ];
    for (directory, name) in files {
        let data = data_of(directory, name);
        for cut in [1, 7, 40, 300, data.len() / 5] {
            // A stream that begins with its tables is as good as a whole one behind something else.
            if directory == "mpegts" && cut < TS_PACKET_BYTES {
                continue;
            }
            let report = checked(&data[cut..]);
            assert_eq!(
                report.verdict,
                Verdict::Damaged,
                "{name} without {cut} bytes: {report:?}"
            );
            let mut messages = report.problems.listed().iter().map(|problem| &problem.message);
            let is_told = |message: &String| message.contains("the start of") || message.contains("starts with zeros");
            assert!(messages.any(is_told), "{name}: {report:?}");
        }
    }
}

#[test]
fn chunks_behind_the_sound_tell_of_a_lost_start() {
    let list = b"LIST\x0e\0\0\0INFOIART\x02\0\0\0A\0";
    let samples: Vec<u8> = (0..20_000_u32).map(|index| (index * index / 77) as u8).collect();
    let size = (4 + 24 + 8 + samples.len() + list.len()) as u32;
    let header = [
        &b"RIFF"[..],
        &size.to_le_bytes(),
        b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x40\x1f\0\0\x01\0\x08\0data",
    ];
    let wav = [
        &header.concat()[..],
        &(samples.len() as u32).to_le_bytes(),
        &samples,
        list,
    ]
    .concat();
    assert_eq!(checked(&wav).verdict, Verdict::Intact);
    assert_eq!(checked(&wav[1000..]).verdict, Verdict::Damaged);
    assert_eq!(
        checked(&wav[1000..wav.len() - list.len()]).verdict,
        Verdict::Unsupported
    );
    let archive = [&samples[..], &wav].concat();
    assert_eq!(checked(&archive).verdict, Verdict::Unsupported);
    // Sound alone, however it is coded, tells nothing.
    assert_eq!(checked(&samples).verdict, Verdict::Unsupported);
}

#[test]
fn what_is_left_is_played_and_repaired() {
    for (directory, name) in [("flac", "s16_stereo.flac"), ("wavpack", "stereo.wv")] {
        let data = data_of(directory, name);
        let rest = &data[data.len() / 4..];
        let (new, changes) = repaired(rest);
        assert_eq!(changes[0], ChangeKind::ForeignBytesRemoved, "{name}");
        let (all, left) = (sound(&data), sound(&new));
        assert!(!left.is_empty() && all.ends_with(&left), "{name}");
        assert_eq!(sound(rest), left, "{name}");
    }
}

#[test]
fn opus_gets_new_headers() {
    let data = data_of("opus", "wide_stereo.opus");
    let pages: Vec<_> = memchr::memmem::find_iter(&data, b"OggS").collect();
    let (all, whole) = (sound(&data), sound(&repaired(&data[10..]).0));
    // Nothing tells the delay of the encoder any more.
    let delay = whole.len() - all.len();
    assert!(delay > 0 && whole[delay..] == all);
    let (new, changes) = repaired(&data[pages[2] + 1..]);
    assert_eq!(
        changes,
        [ChangeKind::ForeignBytesRemoved, ChangeKind::DescriptionRewritten]
    );
    assert!(!sound(&new).is_empty());

    let vorbis = data_of("vorbis", "q5_stereo.ogg");
    let pages: Vec<_> = memchr::memmem::find_iter(&vorbis, b"OggS").collect();
    let report = repair(
        &vorbis[pages[2]..],
        &mut Cursor::new(Vec::new()),
        &RepairOptions::default(),
    )
    .unwrap();
    assert!(matches!(report.outcome, Outcome::Unrecoverable(_)), "{report:?}");
}

#[test]
fn pictures_programs_and_texts_are_no_sound() {
    let picture = [&b"\0\0\0\x18ftypavif\0\0\0\0avifmif1\0\0\0\x0cmetaiinf"[..], &[7; 500]].concat();
    let text = b"use wide::f32x4;\n".repeat(50);
    // Offsets in a program, each of which could be a header of layer I in the free format.
    let table: Vec<u8> = (0..400_u32)
        .flat_map(|index| [index as u8, 0xff, 0xff, 0x04 | (index as u8 & 3) << 6])
        .collect();
    // Rows of a picture with opaque white.
    let rows: Vec<u8> = (0..100_u8)
        .flat_map(|row| {
            [
                &[0xff, 0xff, 0, 0][..],
                &[row; 60],
                &[0, 0, 0, 19, 0xff, 0xff, 0xff, 0xff],
            ]
            .concat()
        })
        .collect();
    for (name, data) in [("picture", picture), ("text", text), ("table", table), ("rows", rows)] {
        let report = checked(&data);
        assert_eq!(report.verdict, Verdict::Unsupported, "{name}: {report:?}");
    }
}
