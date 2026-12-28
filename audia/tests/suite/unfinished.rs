//! Recordings whose program ended before it wrote the length into the header.

use std::io::Cursor;

use audia::{
    AudioReader, ProblemKind, ReaderOptions,
    check::{CheckOptions, Depth, Verdict, check},
    repair::{Outcome, RepairOptions, repair},
};

use crate::samples::{UNFINISHED, sample};

const CUES: [u8; 4] = [0x1c, 0x53, 0xbb, 0x6b];
const DURATION: [u8; 3] = [0x44, 0x89, 0x88];
const INFO_WITH_CHECKSUM: [u8; 7] = [0x15, 0x49, 0xa9, 0x66, 0xa6, 0xbf, 0x84];
const SEGMENT: [u8; 4] = [0x18, 0x53, 0x80, 0x67];
const UNKNOWN_SIZE: [u8; 8] = [1, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff];
const VOID: u8 = 0xec;

fn find(file: &[u8], bytes: &[u8]) -> usize {
    file.windows(bytes.len()).rposition(|window| window == bytes).unwrap()
}

/// A finished file of 0.2 s with another length in its header.
fn with_length(milliseconds: f64) -> Vec<u8> {
    let mut file = sample("matroska", "flac.mka").data;
    let checksum = find(&file, &INFO_WITH_CHECKSUM) + 5;
    file[checksum] = VOID;
    let duration = find(&file, &DURATION) + DURATION.len();
    file[duration..][..8].copy_from_slice(&milliseconds.to_be_bytes());
    file
}

/// As a program leaves it that is killed while it writes.
fn killed(milliseconds: f64) -> Vec<u8> {
    let mut file = with_length(milliseconds);
    file.truncate(find(&file, &CUES));
    let size = find(&file, &SEGMENT) + SEGMENT.len();
    file[size..][..8].copy_from_slice(&UNKNOWN_SIZE);
    file
}

/// Without counts and index, with the sizes of an empty file and without the speed of the sound, as `GStreamer` leaves it.
fn killed_avi(name: &str) -> Vec<u8> {
    let mut file = sample("avi_lossy", name).data;
    file.truncate(find(&file, b"idx1"));
    let movie = find(&file, b"movi");
    file[4..8].copy_from_slice(&(movie as u32 - 4).to_le_bytes());
    file[movie - 4..movie].copy_from_slice(&4_u32.to_le_bytes());
    let sound = find(&file, b"auds");
    // the scale is 1 in such files, and the rate, the start and the length are 0
    file[sound + 24..sound + 36].fill(0);
    file
}

fn flv_with_length(seconds: f64) -> Vec<u8> {
    let mut file = sample("flv", "pcm.flv").data;
    let place = find(&file, b"duration\0") + b"duration\0".len();
    file[place..][..8].copy_from_slice(&seconds.to_be_bytes());
    file
}

fn repaired(file: &[u8]) -> Vec<u8> {
    let mut out = Cursor::new(Vec::new());
    let report = repair(file, &mut out, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired);
    let new = out.into_inner();
    let again = repair(new.as_slice(), &mut Cursor::new(Vec::new()), &RepairOptions::default()).unwrap();
    assert_eq!(again.outcome, Outcome::Intact);
    new
}

fn kinds_of(file: &[u8]) -> Vec<ProblemKind> {
    let report = check(file, &CheckOptions::default()).unwrap();
    report.problems.listed().iter().map(|problem| problem.kind).collect()
}

fn samples_of(file: &[u8]) -> Vec<u8> {
    let mut reader = AudioReader::new(file, &ReaderOptions::default()).unwrap();
    let mut bytes = Vec::new();
    while let Some(block) = reader.next_native().unwrap() {
        block.samples.write_bytes(&mut bytes);
    }
    bytes
}

fn unfinished_files() -> Vec<Vec<u8>> {
    vec![
        sample("matroska", UNFINISHED).data,
        with_length(0.0),
        with_length(f64::NAN),
        killed(0.0),
        killed(33_300.0),
    ]
}

#[test]
fn a_recording_without_the_right_length_is_damaged() {
    for (index, file) in unfinished_files().iter().enumerate() {
        for depth in [Depth::Structure, Depth::Full] {
            let options = CheckOptions {
                depth,
                ..CheckOptions::default()
            };
            let report = check(file.as_slice(), &options).unwrap();
            assert_eq!(report.verdict, Verdict::Damaged, "{index}");
            let kinds: Vec<_> = report.problems.listed().iter().map(|problem| problem.kind).collect();
            assert_eq!(kinds, [ProblemKind::Length], "{index}: {report:?}");
        }
    }
}

#[test]
fn a_length_that_is_nearly_right_is_no_damage() {
    for file in [
        with_length(200.0),
        with_length(1_000.0),
        with_length(33_300.0),
        killed(200.0),
    ] {
        let report = check(file.as_slice(), &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
    }
}

#[test]
fn a_repaired_recording_has_its_length_and_all_sound() {
    let sound = samples_of(&sample("matroska", "flac.mka").data);
    for (index, file) in unfinished_files().iter().enumerate() {
        let new = repaired(file);
        assert_eq!(samples_of(&new), sound, "{index}");
        assert!(find(&new, &CUES) > 0);
        let duration = find(&new, &DURATION) + DURATION.len();
        let duration = f64::from_be_bytes(new[duration..][..8].try_into().unwrap());
        assert!((199.0..=201.0).contains(&duration), "{index}: {duration}");
    }
}

#[test]
fn avi_without_its_sizes_is_read_and_gets_them_back() {
    for name in ["mp3.avi", "ac3.avi"] {
        let sound = samples_of(&sample("avi_lossy", name).data);
        let file = killed_avi(name);
        assert_eq!(kinds_of(&file), [ProblemKind::Length], "{name}");
        assert_eq!(samples_of(&file), sound, "{name}");
        let new = repaired(&file);
        assert_eq!(samples_of(&new), sound, "{name}");
        let header = find(&new, b"auds");
        let field = |place: usize| u32::from_le_bytes(new[header + place..][..4].try_into().unwrap());
        let chunks = new.windows(4).filter(|&id| id == b"00wb").count() / 2;
        assert_eq!(field(32) as usize, chunks, "{name}");
        assert_eq!(
            [field(24), field(44)],
            [u32::from_le_bytes(new[header + 68..][..4].try_into().unwrap()), 0]
        );
    }
}

#[test]
fn flv_with_the_length_of_its_plan_gets_the_real_one() {
    assert_eq!(kinds_of(&flv_with_length(33.3)), [ProblemKind::Length]);
    assert_eq!(kinds_of(&flv_with_length(0.0)), []);
    let new = repaired(&flv_with_length(33.3));
    assert_eq!(samples_of(&new), samples_of(&sample("flv", "pcm.flv").data));
    let place = find(&new, b"duration\0") + b"duration\0".len();
    let told = f64::from_be_bytes(new[place..][..8].try_into().unwrap());
    assert!(told < 1.0, "{told}");
}

#[test]
fn flv_whose_last_picture_is_shown_late_is_finished() {
    const TAG_HEADER: u32 = 11;
    /// Shown 33 s after its decoding.
    const PICTURE: [u8; 6] = [0x27, 1, 0, 0x80, 0xE8, 0];
    let mut file = flv_with_length(33.3);
    file.extend([&[9, 0, 0, PICTURE.len() as u8, 0, 1, 0xF4, 0, 0, 0, 0][..], &PICTURE].concat());
    file.extend((TAG_HEADER + PICTURE.len() as u32).to_be_bytes());
    assert_eq!(kinds_of(&file), []);
}
