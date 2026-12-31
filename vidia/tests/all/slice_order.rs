//! H.264 without a container whose slices may come in any order, so that a picture ends only where the next one begins.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use std::{fs, ops::Range, path::Path, time::Duration};

use vidia::{
    Cancel, Limits,
    check::{CheckOptions, ProblemKind, Verdict, check},
    containers,
    repair::{Outcome, RepairOptions, repair},
};

const START_CODE: [u8; 4] = [0, 0, 0, 1];
const SEQUENCE_SET: u8 = 7;

/// The units of a sample as a stream of its own that announces the baseline profile without its usual constraints, and where the units lie.
fn stream() -> (Vec<u8>, Vec<Range<usize>>) {
    /// Of an `avcC` record with one set of each kind.
    const FIRST_SET: usize = 6;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/h264/baseline_cavlc.mp4");
    let file = fs::read(path).unwrap();
    let mut demuxer = containers::open(&file, Limits::default(), &Cancel::default()).unwrap();
    let config = demuxer.info().tracks[0].codec_config.clone();
    let mut units = Vec::new();
    let (size, rest) = config[FIRST_SET..].split_first_chunk().unwrap();
    let (set, rest) = rest.split_at(u16::from_be_bytes(*size).into());
    units.push([&set[..2], &[0], &set[3..]].concat());
    // the count of the other sets and the size of the only one
    units.push(rest[3..].to_vec());
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let mut rest = &packet.data[..];
        while let Some((size, behind)) = rest.split_first_chunk() {
            let (unit, behind) = behind.split_at(u32::from_be_bytes(*size) as usize);
            units.push(unit.to_vec());
            rest = behind;
        }
    }
    let mut data = Vec::new();
    let mut slices = Vec::new();
    for unit in units {
        const KIND: u8 = 0x1F;
        data.extend(START_CODE);
        let start = data.len();
        data.extend(&unit);
        if matches!(unit[0] & KIND, 1 | 5) {
            slices.push(start..data.len());
        }
    }
    assert_eq!(data[START_CODE.len()] & 0x1F, SEQUENCE_SET);
    (data, slices)
}

#[test]
fn damage_is_blamed_on_the_picture_that_has_it() {
    let (data, slices) = stream();
    let intact = check(&data, &CheckOptions::default()).unwrap();
    assert_eq!(intact.verdict, Verdict::Intact, "{intact:?}");
    assert_eq!(intact.frames, slices.len() as u64);
    let frame = Duration::from_millis(40);
    for number in [slices.len() / 2, slices.len() - 1] {
        let slice = &slices[number];
        let mut data = data.clone();
        data[slice.start + slice.len() / 2..slice.end].fill(0xFF);
        let report = check(&data, &CheckOptions::default()).unwrap();
        let [problem] = &report.problems[..] else {
            panic!("{number}: {:?}", report.problems)
        };
        assert_eq!(problem.kind, ProblemKind::Video, "{number}");
        assert_eq!(problem.time, Some(frame * number as u32), "{number}");
        let options = RepairOptions {
            only_whole: true,
            ..RepairOptions::default()
        };
        let Outcome::Repaired(repaired) = repair(&data, &options).unwrap() else {
            panic!("{number}")
        };
        // a key picture follows the first one
        assert_eq!(repaired.frames_kept, slices.len() as u64 - 1);
        let report = check(&repaired.output.to_bytes(), &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{number}: {:?}", report.problems);
    }
}
