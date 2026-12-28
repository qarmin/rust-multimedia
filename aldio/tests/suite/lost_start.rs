//! Files whose first part is missing, and whole ones behind something else, which look much the same.

use std::io::Cursor;

use aldio::{
    AudioReader, ReaderOptions,
    check::{CheckOptions, Report, Verdict, check},
    containers::ContainerFormat,
    repair::{ChangeKind, Outcome, RepairOptions, repair},
};

use crate::samples::{LOSSLESS, LOSSY, samples};

const TS_PACKET_BYTES: usize = 188;

const TS_PACKET_START: [u8; 4] = [0x47, 1, 0, 0x10];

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
fn frames_in_packets_of_a_transport_stream_are_no_file_of_their_own() {
    const FRAME_BYTES: u8 = 46;
    let mut frame = [0; FRAME_BYTES as usize];
    frame[..7].copy_from_slice(&[0xff, 0xf1, 0x50, 0x80, FRAME_BYTES >> 3, FRAME_BYTES << 5 | 0x1f, 0xfc]);
    let frames = frame.repeat((TS_PACKET_BYTES - TS_PACKET_START.len()) / frame.len());
    assert_eq!(ContainerFormat::detect(&frames.repeat(20)), Some(ContainerFormat::Adts));
    let packets = [&TS_PACKET_START[..], &frames].concat().repeat(20);
    let rest = &packets[55..];
    assert_eq!(ContainerFormat::detect(rest), None);
    let report = checked(rest);
    assert_eq!(report.verdict, Verdict::Damaged);
    assert!(
        report.problems.listed()[0].message.contains("a packet of MPEG-TS"),
        "{report:?}"
    );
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
        ("mpegts_pcm", "stereo.m2ts"),
        ("mpegps", "mp2.mpg"),
        ("mpegps", "ac3.vob"),
        ("mpegps_pcm", "stereo.vob"),
        ("mpegps_music", "mlp.aob"),
        ("mpegps_music", "s24_stereo_96000.aob"),
        ("avi", "pcm.avi"),
        ("avi", "adpcm_ms.avi"),
        ("caf", "alac_s16_stereo.caf"),
        ("adpcm", "adx_stereo.adx"),
    ];
    for (directory, name) in files {
        let data = data_of(directory, name);
        // An odd place is never the start of a pack.
        for cut in [1, 7, 40, 300, (data.len() / 5) | 1] {
            // A stream that begins with its tables is as good as a whole one behind something else.
            if directory.starts_with("mpegts") && cut < TS_PACKET_BYTES {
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
fn sound_in_front_of_the_tables_of_a_transport_stream_stays() {
    const TABLES: usize = 3;
    let data = data_of("mpegts", "aac.ts");
    let (tables, packets) = data.split_at(TABLES * TS_PACKET_BYTES);
    let rest = [&packets[packets.len() - 88..], packets, tables].concat();
    assert_eq!(checked(&rest).verdict, Verdict::Damaged);
    assert_eq!(sound(&rest), sound(&data));
    let (new, _) = repaired(&rest);
    assert_eq!(sound(&new), sound(&data));
}

/// It begins with a whole packet in the middle of a unit, as those of receivers do, and nothing is wrong with it.
#[test]
fn recordings_may_begin_in_front_of_their_tables() {
    const TABLES: usize = 3;
    for (directory, name) in [
        ("mpegts", "mp3.ts"),
        ("mpegts_latm", "many_units.ts"),
        ("mpegts_opus", "stereo.ts"),
    ] {
        let data = data_of(directory, name);
        let (tables, packets) = data.split_at(TABLES * TS_PACKET_BYTES);
        let mut later = packets.chunks(TS_PACKET_BYTES).skip(1);
        let second_unit = later.position(|packet| packet[1] & 0x40 != 0);
        let cut = second_unit.map(|packet| (packet * TS_PACKET_BYTES, (packet + 1) * TS_PACKET_BYTES));
        for (start, first_heard) in [(0, 0)].into_iter().chain(cut) {
            let recording = [&packets[start..], tables].concat();
            let report = checked(&recording);
            assert_eq!(report.verdict, Verdict::Intact, "{name}: {report:?}");
            let heard = [tables, &packets[first_heard..]].concat();
            assert_eq!(sound(&recording), sound(&heard), "{name}");
        }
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
    // Raw samples, a few of which could be headers of layer II in the free format.
    let samples = [
        &[1, 2, 3, 4][..],
        &[&[0xff, 0xfd, 0, 0][..], &[0; 3000]].concat().repeat(3),
        &[5; 10_000],
    ]
    .concat();
    // Its last bytes are a chunk as in WAV.
    let covox = [
        &b"\xff\x55\xff\xaa\xff\x55\xff\xaa\x08\x94"[..],
        &[0x80; 5000],
        b"LIST\x0e\0\0\0INFOIART\x02\0\0\0A\0",
    ]
    .concat();
    for (name, data) in [
        ("picture", picture),
        ("text", text),
        ("table", table),
        ("rows", rows),
        ("samples", samples),
        ("covox", covox),
    ] {
        let report = checked(&data);
        assert_eq!(report.verdict, Verdict::Unsupported, "{name}: {report:?}");
    }
}

#[test]
fn frames_in_other_files_are_not_checked() {
    const PACK: usize = 2048;
    let sound = [data_of("mpeg", "l3_128k_joint.mp3"), data_of("ac3", "stereo.ac3")];
    let others: [&[u8]; 9] = [
        b"\0\0\x01\xba\x44\0\x04\0\x04\x01\x01\x89\xc3\xf8",
        b"II*\0\x08\0\0\0",
        b"MM\0*\0\0\0\x08",
        b"\0\0\x01\xb3\x16\0\x90\x13",
        b"\x1f\x8b\x08\0\0\0\0\0",
        b"\x7fELF\x02\x01\x01\0",
        b"Creative Voice File\x1a\x1a\0",
        b"NIST_1A\n   1024\n",
        b"PRAM\0\0\x02\x3c",
    ];
    for data in &sound {
        assert_eq!(checked(data).verdict, Verdict::Intact);
        for other in others {
            // In pieces between headers, as in a file of a DVD.
            let whole: Vec<_> = data.chunks(PACK).flat_map(|piece| [other, piece].concat()).collect();
            let report = checked(&whole);
            assert_eq!(report.verdict, Verdict::Unsupported, "{other:?}: {report:?}");
            // The first one is a container that can be read, but has no packets here.
            let is_named = |text: &String| text.contains("it looks like") || text.contains("MPEG program stream");
            assert!(report.unsupported.iter().any(is_named), "{report:?}");
        }
    }
}
