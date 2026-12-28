//! Coded sound in WAV that is packed for a digital output and looks like PCM.

use std::{io::Cursor, time::Duration};

use audia::{
    Control, ErrorKind, ReaderOptions, StreamSource,
    check::{CheckOptions, Report, Verdict, check},
    containers,
    cut::{CutOptions, cut},
    decode,
    media::Codec,
    repair::{ChangeKind, Outcome, Repair, RepairOptions, repair},
};

use crate::samples::samples;

const HEADER_BYTES: usize = 44;
const AC3: Form = Form {
    number: 1,
    distance: 6144,
    counts_bytes: false,
};
const FORMS: [(&str, &str, Form); 5] = [
    ("ac3", "surround.ac3", AC3),
    (
        "ac3",
        "surround.eac3",
        Form {
            number: 21,
            distance: 24_576,
            counts_bytes: true,
        },
    ),
    (
        "aac",
        "64k_stereo.aac",
        Form {
            number: 7,
            distance: 4096,
            counts_bytes: false,
        },
    ),
    (
        "mpeg",
        "l2_stereo.mp2",
        Form {
            number: 5,
            distance: 4608,
            counts_bytes: false,
        },
    ),
    (
        "mpeg",
        "l1_stereo.mp1",
        Form {
            number: 4,
            distance: 1536,
            counts_bytes: false,
        },
    ),
];

#[derive(Clone, Copy)]
struct Form {
    number: u16,
    distance: usize,
    counts_bytes: bool,
}

fn in_wav(sound: &[u8]) -> Vec<u8> {
    let bytes = sound.len() as u32;
    let mut file = b"RIFF".to_vec();
    file.extend((bytes + HEADER_BYTES as u32 - 8).to_le_bytes());
    file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x02\0\x80\xbb\0\0\0\xee\x02\0\x04\0\x10\0data");
    file.extend(bytes.to_le_bytes());
    file.extend(sound);
    file
}

fn packets(data: &[u8]) -> Vec<Vec<u8>> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        packets.push(packet.data.into_owned());
    }
    packets
}

/// Packs a packet into each burst.
fn bursts(packets: &[Vec<u8>], form: Form) -> Vec<u8> {
    let mut sound = Vec::new();
    for packet in packets {
        let start = sound.len();
        let bytes = packet.len().next_multiple_of(2);
        let length = if form.counts_bytes { bytes } else { bytes * 8 };
        for word in [0xf872, 0x4e1f, form.number, length as u16] {
            sound.extend(word.to_le_bytes());
        }
        for pair in packet.chunks(2) {
            sound.extend([pair.get(1).copied().unwrap_or(0), pair[0]]);
        }
        assert!(sound.len() <= start + form.distance);
        sound.resize(start + form.distance, 0);
    }
    sound
}

fn sample(directory: &str, name: &str) -> Vec<u8> {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap().data
}

fn packed_ac3() -> Vec<u8> {
    bursts(&packets(&sample("ac3", "surround.ac3")), AC3)
}

fn checked(file: &[u8]) -> Report {
    check(file, &CheckOptions::default()).unwrap()
}

fn sound_of(file: &[u8]) -> Vec<f32> {
    decode::<f32>(file, &ReaderOptions::default()).unwrap().samples
}

fn repaired(file: &[u8]) -> (Vec<u8>, Repair) {
    let mut new = Cursor::new(Vec::new());
    let report = repair(file, &mut new, &RepairOptions::default()).unwrap();
    (new.into_inner(), report)
}

#[test]
fn packed_frames_sound_like_bare_ones() {
    for (directory, name, form) in FORMS {
        let bare = sample(directory, name);
        let file = in_wav(&bursts(&packets(&bare), form));
        let report = checked(&file);
        assert_eq!(report.verdict, Verdict::Intact, "{name}: {report:?}");
        assert_eq!(report.tracks[0].codec, checked(&bare).tracks[0].codec, "{name}");
        assert_eq!(packets(&file), packets(&bare), "{name}");
        assert_eq!(sound_of(&file), sound_of(&bare), "{name}");
    }
}

#[test]
fn recordings_begin_and_end_anywhere() {
    let sound = packed_ac3();
    let all = sound.len() / AC3.distance;
    let zeros = [vec![0; 100_000], sound.clone()].concat();
    let pause = [&sound[..2 * AC3.distance], &[0; 7002], &sound[2 * AC3.distance..]].concat();
    for (what, sound, left) in [
        ("without its start", &sound[600..], all - 1),
        ("without its end", &sound[..sound.len() - AC3.distance + 50], all - 1),
        ("behind silence", &zeros[..], all),
        ("with a pause", &pause[..], all),
    ] {
        let file = in_wav(sound);
        assert_eq!(checked(&file).verdict, Verdict::Intact, "{what}");
        assert_eq!(packets(&file).len(), left, "{what}");
    }
}

#[test]
fn pcm_stays_pcm() {
    let noise: Vec<u8> = (0..400_000_u64).map(|index| (index * index / 7 % 251) as u8).collect();
    let mut with_words = noise.clone();
    let packed = packed_ac3();
    with_words[4000..4008].copy_from_slice(&packed[..8]);
    // A little of it in front of something else.
    let mixed = [&packed[..3 * AC3.distance], &noise].concat();
    for sound in [noise, with_words, mixed] {
        let report = checked(&in_wav(&sound));
        assert_eq!(report.verdict, Verdict::Intact);
        assert!(matches!(report.tracks[0].codec, Codec::Pcm(_)));
    }
}

#[test]
fn lost_starts_of_bursts_come_back() {
    for (directory, name, form) in FORMS {
        let whole = in_wav(&bursts(&packets(&sample(directory, name)), form));
        let mut file = whole.clone();
        let place = HEADER_BYTES + 2 * form.distance;
        file[place..place + 6].fill(0x55);
        assert_eq!(checked(&file).verdict, Verdict::Damaged, "{name}");
        assert_eq!(sound_of(&file).len(), sound_of(&whole).len(), "{name}");
        let (new, report) = repaired(&file);
        assert_eq!(report.outcome, Outcome::Repaired, "{name}: {report:?}");
        assert_eq!(new, whole, "{name}");
    }
}

#[test]
fn damaged_frames_of_ac3_become_silent() {
    for (directory, name, form) in &FORMS[..2] {
        let whole = in_wav(&bursts(&packets(&sample(directory, name)), *form));
        let burst = HEADER_BYTES + 2 * form.distance;
        // In the frame, its header, and all up to the next burst but one.
        for damage in [
            burst + 700..burst + 720,
            burst + 8..burst + 20,
            burst..burst + 2 * form.distance,
        ] {
            let mut file = whole.clone();
            file[damage.clone()].fill(0x55);
            assert_eq!(checked(&file).verdict, Verdict::Damaged, "{name}: {damage:?}");
            let (new, report) = repaired(&file);
            assert_eq!(report.outcome, Outcome::Repaired, "{name}: {damage:?}: {report:?}");
            assert_eq!(new.len(), whole.len());
            assert_eq!(new[..burst], whole[..burst]);
            assert_eq!(new[burst + 2 * form.distance..], whole[burst + 2 * form.distance..]);
            assert_eq!(sound_of(&new).len(), sound_of(&whole).len(), "{name}: {damage:?}");
            let kinds = report.changes.listed().iter().map(|change| change.kind);
            assert!(kinds.into_iter().any(|kind| kind == ChangeKind::Silenced));
        }
    }
}

#[test]
fn bursts_that_lost_bytes_are_filled_up() {
    let form = AC3;
    let whole = in_wav(&packed_ac3());
    let sound = sound_of(&whole);
    let burst = HEADER_BYTES + 2 * form.distance;
    for lost in [700..1001, 700..1000, 100..5000] {
        for has_right_sizes in [false, true] {
            let what = format!("{lost:?}, {has_right_sizes}");
            let changed = [&whole[HEADER_BYTES..burst + lost.start], &whole[burst + lost.end..]].concat();
            let mut file = in_wav(&changed);
            if !has_right_sizes {
                file[..HEADER_BYTES].copy_from_slice(&whole[..HEADER_BYTES]);
            }
            assert_eq!(checked(&file).verdict, Verdict::Damaged, "{what}");
            assert_eq!(sound_of(&file).len(), sound.len(), "{what}");
            let (new, report) = repaired(&file);
            assert_eq!(report.outcome, Outcome::Repaired, "{what}: {report:?}");
            assert_eq!(new.len(), whole.len(), "{what}: {report:?}");
            assert_eq!(new[..burst], whole[..burst], "{what}");
            assert_eq!(new[burst + form.distance..], whole[burst + form.distance..], "{what}");
            assert_eq!(sound_of(&new).len(), sound.len(), "{what}");
        }
    }
}

#[test]
fn bytes_lost_or_added_between_frames_do_no_harm() {
    let whole = in_wav(&packed_ac3());
    let next = HEADER_BYTES + 3 * AC3.distance;
    for (lost, added) in [(31, 0), (200, 0), (0, 1), (900, 2901), (900, 2900)] {
        let mut file = whole.clone();
        file.splice(next - lost..next, vec![if added == 1 { 0 } else { 0x55 }; added]);
        assert_eq!(checked(&file).verdict, Verdict::Damaged);
        let (new, report) = repaired(&file);
        assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
        assert!(
            new.len() == whole.len() && sound_of(&new) == sound_of(&whole),
            "{lost}, {added}"
        );
        assert!(added > 0 || new == whole, "{lost}, {added}");
        file.extend(b"LIST\x04\0\0\0INFO");
        let (new, report) = repaired(&file);
        assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
        assert!(sound_of(&new) == sound_of(&whole), "{lost}, {added}");
    }
}

#[test]
fn parts_have_whole_bursts() {
    for (directory, name, form) in FORMS {
        let whole = in_wav(&bursts(&packets(&sample(directory, name)), form));
        let options = CutOptions {
            start: Duration::from_millis(70),
            end: Some(Duration::from_millis(100)),
            ..CutOptions::default()
        };
        let mut new = Cursor::new(Vec::new());
        let part = cut(&whole[..], &mut new, &options).unwrap();
        let new = new.into_inner();
        assert_eq!(checked(&new).verdict, Verdict::Intact, "{name}");
        let (new, whole) = (packets(&new), packets(&whole));
        assert_eq!(new.len() as u64, part.packets, "{name}");
        assert!(
            new.len() < whole.len() && whole.windows(new.len()).any(|part| part == new),
            "{name}"
        );
    }
}

#[test]
fn what_cannot_be_read_is_unsupported() {
    let true_hd = Form {
        number: 22,
        distance: 61_440,
        counts_bytes: true,
    };
    let file = in_wav(&bursts(&vec![vec![1; 5000]; 4], true_hd));
    assert_eq!(checked(&file).verdict, Verdict::Unsupported);
    let stream = StreamSource::new(Cursor::new(in_wav(&packed_ac3())));
    let error = containers::open(stream, &Control::default()).err().unwrap();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

#[test]
fn bare_dts_is_no_pcm() {
    const FRAME_BYTES: usize = 4096;
    let mut sound: Vec<u8> = (0..20 * FRAME_BYTES as u64)
        .map(|index| (index * index / 7 % 251) as u8)
        .collect();
    for frame in sound[1000..].as_chunks_mut::<FRAME_BYTES>().0 {
        frame[..4].copy_from_slice(&[0xff, 0x1f, 0x00, 0xe8]);
    }
    let file = in_wav(&sound);
    let report = checked(&file);
    assert_eq!(report.verdict, Verdict::Unsupported);
    let demuxer = containers::open(&file[..], &Control::default()).unwrap();
    assert_eq!(demuxer.tracks()[0].samples, Some(sound.len() as u64 / 4));
    assert_eq!(demuxer.tracks()[0].codec.to_string(), "dts");
}
