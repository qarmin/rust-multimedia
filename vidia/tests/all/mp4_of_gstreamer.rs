//! MP4 as the muxers of GStreamer write it.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use vidia::{
    Cancel, Limits,
    check::{CheckOptions, Verdict, check},
    containers,
    media::TrackKind,
};

use crate::repair::{assert_faithful, fixed, read};

const PICTURES: usize = 5;

fn boxed(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
    [&(body.len() as u32 + 8).to_be_bytes()[..], &kind, body].concat()
}

fn numbers(kind: [u8; 4], values: &[u32]) -> Vec<u8> {
    let body: Vec<_> = values.iter().flat_map(|value| value.to_be_bytes()).collect();
    boxed(kind, &body)
}

fn description(usual_bytes: u32) -> Vec<u8> {
    const TIMESCALE: u32 = 1000;
    const WIDTH: u32 = 64;
    const HEIGHT: u32 = 48;
    let mut entry = [0; 78];
    entry[7] = 1;
    entry[25] = WIDTH as u8;
    entry[27] = HEIGHT as u8;
    entry[41] = 1;
    entry[75] = 24;
    entry[76..].fill(0xff);
    let tables = [
        boxed(
            *b"stsd",
            &[&[0, 0, 0, 0, 0, 0, 0, 1][..], &boxed(*b"jpeg", &entry)].concat(),
        ),
        numbers(*b"stts", &[0, 0]),
        numbers(*b"stsc", &[0, 0]),
        numbers(*b"stsz", &[0, 0, 0]),
        numbers(*b"stco", &[0, 0]),
    ];
    let media = [
        numbers(*b"mdhd", &[0, 0, 0, TIMESCALE, 0, 0]),
        boxed(*b"hdlr", b"\0\0\0\0\0\0\0\0vide\0\0\0\0\0\0\0\0\0\0\0\0\0"),
        boxed(*b"minf", &boxed(*b"stbl", &tables.concat())),
    ];
    let mut header = [0; 21];
    header[..4].copy_from_slice(&[7, 0, 0, 1]);
    header[10] = 0x1_0000;
    header[14] = 0x1_0000;
    header[18] = 0x4000_0000;
    header[19] = WIDTH << 16;
    header[20] = HEIGHT << 16;
    let track = [numbers(*b"tkhd", &header), boxed(*b"mdia", &media.concat())].concat();
    let movie = [
        numbers(*b"mvhd", &[&[0, 0, 0, TIMESCALE, 0][..], &[0; 20]].concat()),
        boxed(*b"trak", &track),
        boxed(*b"mvex", &numbers(*b"trex", &[0, 1, 1, 0, usual_bytes, 0])),
    ];
    boxed(*b"moov", &movie.concat())
}

/// The same picture several times, each in a run of its own. Only the first run tells the size and the duration, and with `usual_bytes`
/// the description of the file does so as well.
fn fragment_of_like_pictures(picture: &[u8], usual_bytes: u32) -> Vec<u8> {
    /// The runs count from the start of the fragment.
    const BASE_IS_FRAGMENT: u32 = 0x2_0000;
    const RUN_WITH_ALL: u32 = 0x301;
    const RUN_WITH_PLACE: u32 = 1;
    const DURATION: u32 = 40;
    let fragment = |data_place: usize| {
        let runs = (0..PICTURES).map(|index| {
            let place = (data_place + index * picture.len()) as u32;
            if index == 0 {
                numbers(*b"trun", &[RUN_WITH_ALL, 1, place, DURATION, picture.len() as u32])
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
    let data_place = fragment(0).len() + 8;
    [
        boxed(*b"ftyp", b"isom\0\0\0\0isom"),
        description(usual_bytes),
        fragment(data_place),
        boxed(*b"mdat", &picture.repeat(PICTURES)),
    ]
    .concat()
}

#[test]
fn sizes_that_only_the_first_run_tells() {
    let source = read("mjpeg/yuv420.avi");
    let mut demuxer = containers::open(&source, Limits::default(), &Cancel::default()).unwrap();
    let picture = demuxer.next_packet().unwrap().unwrap().data.to_vec();

    let told = fragment_of_like_pictures(&picture, picture.len() as u32);
    let report = check(&told, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);
    let untold = fragment_of_like_pictures(&picture, 0);
    let report = check(&untold, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
    let result = fixed(&untold);
    assert_eq!((result.frames_kept, result.frames_lost), (PICTURES as u64, 0));
    assert_faithful("pictures of the same size", &told, &result);
}

/// `mp4mux` of GStreamer makes the description of AC-3 longer after the first fragment stands behind it.
#[test]
fn a_description_over_the_header_of_the_first_fragment() {
    const GROWN: usize = 11;
    let whole = read("mp4/fragmented.mp4");
    let place = |name: &[u8]| whole.windows(name.len()).position(|bytes| bytes == name).unwrap() - 4;
    let (movie, fragment) = (place(b"moov"), place(b"moof"));
    let mut data = whole.clone();
    let grown = ((fragment - movie + GROWN) as u32).to_be_bytes();
    data[movie..movie + 4].copy_from_slice(&grown);
    let free = [&(GROWN as u32).to_be_bytes()[..], b"free", &[0; 3]].concat();
    data[fragment..fragment + GROWN].copy_from_slice(&free);
    let result = fixed(&data);
    assert_eq!((result.frames_kept, result.frames_lost), (25, 0));
    assert_faithful("mp4/fragmented.mp4", &whole, &result);
}

/// `mp4mux` of GStreamer reserves space for the description, and the disk may be full before anything else is written.
#[test]
fn an_empty_description_in_front_of_a_box_that_is_cut_off() {
    let nothing = [boxed(*b"ftyp", b"isom\0\0\0\0isom"), description(0)].concat();
    let report = check(&nothing, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);
    let cut = [&nothing[..], &66_000_u32.to_be_bytes(), b"free"].concat();
    let report = check(&cut, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
}

/// `isomp4mux` of GStreamer takes the time of an encoder that starts at many hours for a part of the sound that is not shown.
#[test]
fn sound_that_would_begin_behind_its_end_is_shown() {
    let whole = read("mp4/audio_faststart.mp4");
    let times_of_sound = |file: &[u8]| {
        let mut demuxer = containers::open(file, Limits::default(), &Cancel::default()).unwrap();
        let is_sound = |kind: &TrackKind| matches!(kind, TrackKind::Audio { .. });
        let track = demuxer
            .info()
            .tracks
            .iter()
            .find(|track| is_sound(&track.kind))
            .unwrap()
            .id;
        let mut times = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            if packet.track == track {
                times.push(packet.pts.unwrap());
            }
        }
        times
    };
    let mut wrong = whole.clone();
    let list = wrong.windows(4).rposition(|bytes| bytes == b"elst").unwrap();
    let begin = list + 16;
    let hidden = i64::from(u32::from_be_bytes(whole[begin..begin + 4].try_into().unwrap()));
    wrong[begin..begin + 4].copy_from_slice(&i32::MAX.to_be_bytes());
    let expected: Vec<_> = times_of_sound(&whole).iter().map(|time| time + hidden).collect();
    assert_eq!(times_of_sound(&wrong), expected);
    let report = check(&wrong, &CheckOptions::default()).unwrap();
    assert_eq!(
        (report.verdict, report.problems.len()),
        (Verdict::Damaged, 1),
        "{:?}",
        report.problems
    );
    let new = fixed(&wrong).output.to_bytes().into_owned();
    assert_eq!(check(&new, &CheckOptions::default()).unwrap().verdict, Verdict::Intact);
    assert_eq!(times_of_sound(&new), expected);
}
