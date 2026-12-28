//! MP4 as the muxers of GStreamer write it.

use std::io::Cursor;

use audia::{
    ReaderOptions, StreamSource,
    check::{CheckOptions, Verdict, check},
    cut::{CutOptions, cut},
    decode,
    repair::{Outcome, RepairOptions, repair},
};

use crate::{
    mpeg_damage::{decoded, file, frames},
    old_quicktime::{RATE, boxed, entry, numbers},
    samples::samples,
};

const FRAME_SAMPLES: u32 = 1152;
/// Every other frame of the sample is one byte longer.
const FRAME_BYTES: usize = 418;

fn description(usual_bytes: u32) -> Vec<u8> {
    let tables = [
        boxed(
            *b"stsd",
            &[&[0, 0, 0, 0, 0, 0, 0, 1][..], &entry(*b".mp3", 2, None)].concat(),
        ),
        numbers(*b"stts", &[0, 0]),
        numbers(*b"stsc", &[0, 0]),
        numbers(*b"stsz", &[0, 0, 0]),
        numbers(*b"stco", &[0, 0]),
    ];
    let media = [
        numbers(*b"mdhd", &[0, 0, 0, RATE, 0, 0]),
        boxed(*b"hdlr", b"\0\0\0\0mhlrsoun\0\0\0\0\0\0\0\0\0\0\0\0\0"),
        boxed(*b"minf", &boxed(*b"stbl", &tables.concat())),
    ];
    let mut header = [0; 21];
    header[3] = 1;
    let track = [numbers(*b"tkhd", &header), boxed(*b"mdia", &media.concat())].concat();
    let usual = numbers(*b"trex", &[0, 1, 1, 0, usual_bytes, 0]);
    let parts = [boxed(*b"trak", &track), boxed(*b"mvex", &usual)].concat();
    boxed(*b"moov", &parts)
}

/// Frames of the same size, each in a run of its own. Only the first run tells the size and the duration, and with `usual_bytes` the
/// description of the file does so as well.
fn fragment_of_like_frames(usual_bytes: u32) -> Vec<u8> {
    const COUNT: usize = 5;
    /// The runs count from the start of the fragment.
    const BASE_IS_FRAGMENT: u32 = 0x2_0000;
    const RUN_WITH_ALL: u32 = 0x301;
    const RUN_WITH_PLACE: u32 = 1;
    let whole = file("l3_128k_joint.mp3");
    let sound: Vec<_> = frames(&whole)
        .into_iter()
        .filter(|frame| frame.len() == FRAME_BYTES)
        .take(COUNT)
        .flat_map(|frame| whole[frame].to_vec())
        .collect();
    assert_eq!(sound.len(), COUNT * FRAME_BYTES);
    let fragment = |sound_place: usize| {
        let runs = (0..COUNT).map(|index| {
            let place = (sound_place + index * FRAME_BYTES) as u32;
            if index == 0 {
                numbers(*b"trun", &[RUN_WITH_ALL, 1, place, FRAME_SAMPLES, FRAME_BYTES as u32])
            } else {
                numbers(*b"trun", &[RUN_WITH_PLACE, 1, place])
            }
        });
        let parts = [
            numbers(*b"tfhd", &[BASE_IS_FRAGMENT, 1]),
            numbers(*b"tfdt", &[0, 0]),
            runs.collect::<Vec<_>>().concat(),
        ];
        let track = boxed(*b"traf", &parts.concat());
        boxed(*b"moof", &[numbers(*b"mfhd", &[0, 1]), track].concat())
    };
    let sound_place = fragment(0).len() + 8;
    [
        boxed(*b"ftyp", b"isom\0\0\0\0isom"),
        description(usual_bytes),
        fragment(sound_place),
        boxed(*b"mdat", &sound),
    ]
    .concat()
}

#[test]
fn sizes_that_only_the_first_run_tells() {
    let told = fragment_of_like_frames(FRAME_BYTES as u32);
    let report = check(told.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);
    let untold = fragment_of_like_frames(0);
    let report = check(untold.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
    let (sound, _) = decoded(&told);
    assert!(!sound.is_empty() && decoded(&untold).0 == sound);

    let mut new = Cursor::new(Vec::new());
    let report = repair(untold.as_slice(), &mut new, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    let (found, problems) = decoded(new.get_ref());
    assert!(problems.is_empty() && found == sound);
}

/// A recording of a stream begins at the time that the stream had, and an edit may lead to that place.
#[test]
fn a_damaged_recording_with_a_late_start() {
    const START: u32 = 50_000_000;
    const HIDDEN: u32 = 100;
    let mut late = fragment_of_like_frames(FRAME_BYTES as u32);
    let time = late.windows(4).rposition(|bytes| bytes == b"tfdt").unwrap() + 8;
    late[time..time + 4].copy_from_slice(&START.to_be_bytes());
    let edits = boxed(*b"edts", &numbers(*b"elst", &[0, 1, 0, START + HIDDEN, 0x1_0000]));
    let mut edited = late.clone();
    let track = late.windows(4).position(|bytes| bytes == b"trak").unwrap() + 4;
    edited.splice(track..track, edits.iter().copied());
    for name in [b"moov", b"trak"] {
        let place = late.windows(4).position(|bytes| bytes == name).unwrap() - 4;
        let length = u32::from_be_bytes(late[place..place + 4].try_into().unwrap()) + edits.len() as u32;
        edited[place..place + 4].copy_from_slice(&length.to_be_bytes());
    }
    let usual = decoded(&fragment_of_like_frames(FRAME_BYTES as u32)).0.len();
    assert_eq!(decoded(&late).0.len(), usual);
    assert!(decoded(&edited).0.len() < usual);
    for mut data in [late, edited] {
        let report = check(data.as_slice(), &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);
        let expected = decoded(&data).0.len();
        let live = decode::<f32>(StreamSource::new(Cursor::new(data.clone())), &ReaderOptions::default());
        assert_eq!(live.unwrap().samples.len(), expected);
        let frame = data.len() - 2 * FRAME_BYTES;
        data[frame..frame + 4].fill(0);
        let report = check(data.as_slice(), &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Damaged);
        let mut new = Cursor::new(Vec::new());
        let report = repair(data.as_slice(), &mut new, &RepairOptions::default()).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
        let (found, problems) = decoded(new.get_ref());
        assert!(problems.is_empty(), "{problems:?}");
        assert_eq!(found.len(), expected);
    }
}

/// `mp4mux` of GStreamer reserves space for the description, and the disk may be full before anything else is written.
#[test]
fn an_empty_description_in_front_of_a_box_that_is_cut_off() {
    let nothing = [boxed(*b"ftyp", b"isom\0\0\0\0isom"), description(0)].concat();
    let report = check(nothing.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);
    let cut = [nothing.as_slice(), &66_000_u32.to_be_bytes(), b"free"].concat();
    let report = check(cut.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
}

/// `isomp4mux` of GStreamer takes the time of an encoder that starts at many hours for a part of the sound that is not played, and may list only what
/// is cut off both ends.
#[test]
fn edits_that_leave_out_the_sound() {
    const NAME: &str = "aac_stereo.m4a";
    let whole = samples("mp4")
        .into_iter()
        .find(|sample| sample.name == NAME)
        .unwrap()
        .data;
    let list = whole.windows(4).rposition(|bytes| bytes == b"elst").unwrap();
    let begin = list + 16;
    let mut wrong = whole.clone();
    wrong[begin..begin + 4].copy_from_slice(&i32::MAX.to_be_bytes());
    let report = check(wrong.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
    let (sound, _) = decoded(&wrong);
    assert!(sound.len() >= decoded(&whole).0.len());
    let mut new = Cursor::new(Vec::new());
    let report = repair(wrong.as_slice(), &mut new, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    let (found, problems) = decoded(new.get_ref());
    assert!(problems.is_empty() && found == sound);
    let report = check(new.get_ref().as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);
}

/// The muxers of GStreamer let the packet in front of a pause of the sound last until its end.
#[test]
fn a_pause_that_a_long_packet_tells_stays_in_a_part() {
    const PACKET: u32 = 1024;
    const PAUSE: u32 = 48 * PACKET;
    const PARENTS: [&[u8; 4]; 5] = [b"moov", b"trak", b"mdia", b"minf", b"stbl"];
    const BEFORE: u32 = 4;
    const TOLERANCE: u64 = 2 * PACKET as u64;
    let samples = samples("mp4");
    let mut data = samples
        .into_iter()
        .find(|sample| sample.name == "aac_stereo.m4a")
        .unwrap()
        .data;
    let last = |data: &[u8], name: &[u8; 4]| data.windows(4).rposition(|bytes| bytes == name).unwrap();
    let number = |data: &[u8], place: usize| u32::from_be_bytes(data[place..place + 4].try_into().unwrap());
    let edits = last(&data, b"edts");
    data[edits..edits + 4].copy_from_slice(b"free");
    let sizes = last(&data, b"stsz");
    let count = number(&data, sizes + 12);
    let times = last(&data, b"stts") - 4;
    let old_length = number(&data, times);
    let new = numbers(
        *b"stts",
        &[0, 3, BEFORE, PACKET, 1, PACKET + PAUSE, count - BEFORE - 1, PACKET],
    );
    for parent in PARENTS {
        let place = last(&data, parent) - 4;
        let length = number(&data, place) + new.len() as u32 - old_length;
        data[place..place + 4].copy_from_slice(&length.to_be_bytes());
    }
    data.splice(times..times + old_length as usize, new);
    let report = check(data.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);

    let mut part = Cursor::new(Vec::new());
    let done = cut(data.as_slice(), &mut part, &CutOptions::default()).unwrap();
    let whole = decoded(&data).0.len() as u64;
    let (found, problems) = decoded(part.get_ref());
    assert!(problems.is_empty(), "{problems:?}");
    assert!(
        (found.len() as u64).abs_diff(whole) <= TOLERANCE,
        "{done:?}: {} of {whole}",
        found.len()
    );
    let report = check(part.get_ref().as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);
}
