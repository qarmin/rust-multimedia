//! Pictures that nobody can decode without a key.
#![cfg(all(feature = "repair", feature = "mp4"))]

use std::{fs, ops::Range};

use vidia::{
    Cancel, Limits,
    check::{CheckOptions, Verdict, check},
    containers,
    repair::{Outcome, RepairOptions, repair},
};

use crate::support::corpus;

fn as_encrypted(file: &mut [u8]) {
    const ENTRY: &[u8] = b"avc1";
    let description = file.windows(4).position(|name| name == b"stsd").unwrap();
    let entry = file[description..].windows(4).position(|name| name == ENTRY).unwrap();
    file[description + entry..][..4].copy_from_slice(b"encv");
}

fn sixth_picture(file: &[u8]) -> Range<usize> {
    let mut demuxer = containers::open(file, Limits::default(), &Cancel::default()).unwrap();
    let mut tracks = demuxer.info().tracks.iter();
    let video = tracks.find(|track| track.video().is_some()).unwrap().id;
    let packets = std::iter::from_fn(|| demuxer.next_packet().transpose());
    let packet = packets.flatten().filter(|packet| packet.track == video).nth(5).unwrap();
    let start = packet.offset as usize;
    start..start + packet.data.len()
}

#[test]
fn a_wiped_packet_is_left_out() {
    let mut file = fs::read(corpus().join("mp4/audio_faststart.mp4")).unwrap();
    as_encrypted(&mut file);
    let verdict = |data: &[u8]| check(data, &CheckOptions::default()).unwrap().verdict;
    assert_eq!(verdict(&file), Verdict::Unsupported);

    let place = sixth_picture(&file);
    file[place].fill(0);
    assert_eq!(verdict(&file), Verdict::Damaged);

    let Outcome::Repaired(result) = repair(&file, &RepairOptions::default()).unwrap() else {
        panic!("not repaired");
    };
    assert_eq!(result.frames_lost, 1);
    let mut repaired = Vec::new();
    result.output.write_to(&mut repaired).unwrap();
    assert_eq!(verdict(&repaired), Verdict::Unsupported);
}
