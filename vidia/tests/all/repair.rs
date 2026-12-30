//! Repair of generated samples with damage at known places.
#![cfg(all(feature = "repair", feature = "containers", feature = "codecs"))]

use std::{collections::HashSet, fs, path::Path};

use vidia::{
    Cancel, Error, Limits, Threads, VideoReader,
    check::{CheckOptions, Verdict, check},
    containers,
    media::Frame,
    repair::{Method, Outcome, Reference, RepairOptions, Repaired, repair},
};

/// One sample for each container and codec, with its number of pictures.
const SAMPLES: [(&str, u64); 16] = [
    ("mp4/audio_faststart.mp4", 25),
    ("mp4/fragmented.mp4", 25),
    ("h264/open_gop.mp4", 24),
    ("hevc/closed_gop.mkv", 24),
    ("hevc/open_gop.mp4", 24),
    ("mp4/quicktime_pcm.mov", 25),
    ("vp8/good.webm", 24),
    ("vp9/profile0.webm", 24),
    ("vp9/realtime.ivf", 24),
    ("av1/svt.mp4", 30),
    ("avi/audio_mp3.avi", 25),
    ("mjpeg/yuv420.avi", 8),
    ("asf/mpeg4.asf", 25),
    ("msmpeg4/v3.avi", 14),
    ("ogg/theora.ogv", 25),
    ("ogg/vp8.ogg", 25),
];
const HEADER_BYTES: usize = 32;

pub(crate) fn read(name: &str) -> Vec<u8> {
    fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus").join(name)).unwrap()
}

/// Deterministic noise, xorshift.
fn noise(length: usize, seed: u32) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9) | 1;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state >> 24) as u8
    };
    (0..length).map(|_| next()).collect()
}

fn fix(data: &[u8]) -> Outcome<'_> {
    repair(data, &RepairOptions::default()).unwrap()
}

pub(crate) fn fixed(data: &[u8]) -> Repaired<'_> {
    match fix(data) {
        Outcome::Repaired(result) => *result,
        other => panic!("{other:?}"),
    }
}

fn frames(data: &[u8]) -> Vec<Frame> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    std::iter::from_fn(|| Some(reader.next_frame().unwrap()?.1)).collect()
}

/// The new file is intact and shows nothing that the original did not show.
pub(crate) fn assert_faithful(name: &str, original: &[u8], result: &Repaired<'_>) {
    let output = result.output.to_bytes();
    assert_eq!(output.len() as u64, result.output.len());
    let report = check(&output, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{name}: {:?}", report.problems);
    let known: HashSet<_> = frames(original)
        .into_iter()
        .map(|frame| format!("{:?}", frame.planes))
        .collect();
    let kept = frames(&output);
    assert!(!kept.is_empty(), "{name}");
    for frame in kept {
        assert!(
            known.contains(&format!("{:?}", frame.planes)),
            "{name}: {:?}",
            frame.pts
        );
    }
}

/// A broken length hides the rest of a packet, but not the pieces of pictures and sound in front of it.
#[test]
fn half_readable_packets_of_asf_leave_whole_objects() {
    const DISTANCE: usize = 61;
    let original = read("asf/mpeg4.asf");
    for at in (original.len() / 4..original.len()).step_by(DISTANCE) {
        let mut data = original.clone();
        data[at] = !data[at];
        if let Outcome::Repaired(result) = fix(&data)
            && result.verified
        {
            let report = check(&result.output.to_bytes(), &CheckOptions::default()).unwrap();
            assert_ne!(report.verdict, Verdict::Damaged, "{at}: {:?}", report.problems);
        }
    }
}

/// One entry for each second, which players need to seek.
#[test]
fn a_new_asf_file_has_an_index() {
    const NAME: [u8; 8] = [0x90, 0x08, 0x00, 0x33, 0xB1, 0xE5, 0xCF, 0x11];
    const ENTRIES_AT: usize = 56;
    const ENTRY: usize = 6;
    let original = read("asf/mpeg4.asf");
    let mut data = original;
    let middle = data.len() / 2;
    data[middle..middle + 100].fill(0xFF);
    let new = fixed(&data).output.to_bytes();
    let at = new.windows(NAME.len()).rposition(|bytes| bytes == NAME).unwrap();
    let index = &new[at..];
    assert_eq!(index[16..24], (index.len() as u64).to_le_bytes());
    let entries: Vec<_> = index[ENTRIES_AT..].chunks(ENTRY).map(|entry| entry[0]).collect();
    // the preroll is 3.1 seconds, and a second and a bit follow
    assert_eq!(entries.len(), 5);
    assert_eq!(entries[..4], [0; 4]);
    assert!(entries[4] > 0);
}

#[test]
fn healthy_files_are_left_alone() {
    for (name, _) in SAMPLES {
        assert!(matches!(fix(&read(name)), Outcome::Intact), "{name}");
    }
}

#[test]
fn damaged_beginning_costs_no_picture() {
    for (name, count) in SAMPLES {
        // it says what it holds nowhere but at the beginning
        if name.starts_with("ogg/") {
            continue;
        }
        let original = read(name);
        let mut data = original.clone();
        data[..HEADER_BYTES].copy_from_slice(&noise(HEADER_BYTES, 1));
        let result = fixed(&data);
        assert_eq!((result.frames_kept, result.frames_lost), (count, 0), "{name}");
        // the rest of a movie box tells what its header was
        let is_known = matches!(result.method, Method::HeadersFound | Method::DescriptionMended);
        assert!(is_known, "{name}: {}", result.method);
        assert_faithful(name, &original, &result);
    }
}

#[test]
fn noise_in_the_middle_costs_only_the_pictures_that_depend_on_it() {
    for (name, count) in SAMPLES {
        let original = read(name);
        let mut data = original.clone();
        let start = data.len() / 2;
        let length = data.len() / 20;
        data[start..start + length].copy_from_slice(&noise(length, 2));
        let result = fixed(&data);
        assert!(result.frames_kept < count, "{name}");
        // a wrong picture of Motion JPEG can be a valid one
        if result.verified && !name.starts_with("mjpeg/") {
            assert_faithful(name, &original, &result);
        }
    }
}

/// Streams made for broadcasting can be entered anywhere.
#[test]
fn streams_without_their_start_are_read_on() {
    const LOST: usize = 600;
    for name in [
        "mpegts/hevc.ts",
        "mpegts/mpeg2.m2ts",
        "mpegps/mpeg1.mpg",
        "mpegps/ac3.vob",
    ] {
        let original = read(name);
        let cut = &original[LOST..];
        let report = check(cut, &CheckOptions::default()).unwrap();
        assert!(report.frames > 0, "{name}: {:?}", report.unsupported);
        let mut wiped = original.clone();
        wiped[..LOST].fill(0);
        let result = fixed(&wiped);
        assert_faithful(name, &original, &result);
    }
}

/// The packets behind the damaged header of the first pack are all there.
#[cfg(feature = "mpegps")]
#[test]
fn a_program_stream_without_its_first_pack_header_loses_nothing() {
    const HEADER: usize = 32;
    for name in ["mpegps/mpeg2.vob", "mpegps/mpeg1.mpg"] {
        let mut data = read(name);
        let healthy = check(&data, &CheckOptions::default()).unwrap();
        data[..HEADER].copy_from_slice(&noise(HEADER, 5));
        let report = check(&data, &CheckOptions::default()).unwrap();
        assert_eq!(
            (report.verdict, report.frames),
            (Verdict::Damaged, healthy.frames),
            "{name}"
        );
        let result = fixed(&data);
        assert_eq!((result.frames_kept, result.frames_lost), (healthy.frames, 0), "{name}");
    }
}

/// Its pictures alone would make a file of another container, without the sound and under the wrong name.
#[test]
fn a_cut_off_mxf_is_not_turned_into_another_file() {
    let data = read("mxf/clip.mxf");
    let cut = &data[..data.len() / 10 * 7];
    assert_eq!(check(cut, &CheckOptions::default()).unwrap().verdict, Verdict::Damaged);
    let result = fix(cut);
    assert!(
        matches!(&result, Outcome::Unrecoverable(reason) if reason.contains("trimming")),
        "{result:?}"
    );
}

/// Pictures of zeros pass some decoders, and a check that gives up says nothing about what follows.
#[test]
fn a_result_called_verified_is_intact() {
    const LOST_START: usize = 3271;
    let mut wiped = read("av1/svt.mp4");
    wiped[..LOST_START].fill(0);

    const PICTURE_START: [u8; 4] = [0, 0, 1, 0];
    let mut retyped = read("mpegps/ac3.vob");
    let pictures: Vec<_> = (0..retyped.len() - 8)
        .filter(|&place| retyped[place..].starts_with(&PICTURE_START))
        .collect();
    // a type of picture that MPEG-2 does not have, and noise later on
    retyped[pictures[4] + 5] = 4 << 3;
    let later = pictures[pictures.len() - 2] + 200;
    retyped[later..later + 100].copy_from_slice(&noise(100, 3));
    let report = check(&retyped, &CheckOptions::default()).unwrap();
    assert_eq!(report.unsupported, [""; 0]);

    for data in [wiped, retyped] {
        if let Outcome::Repaired(result) = fix(&data)
            && result.verified
        {
            let report = check(&result.output.to_bytes(), &CheckOptions::default()).unwrap();
            assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);
        }
    }
}

#[test]
fn cut_files_keep_what_is_there() {
    for name in [
        "mp4/audio_faststart.mp4",
        "mp4/fragmented.mp4",
        "hevc/closed_gop.mkv",
        "avi/audio_mp3.avi",
    ] {
        let original = read(name);
        let result = fixed(&original[..original.len() * 3 / 4]);
        assert!(result.frames_kept >= 12, "{name}: {}", result.frames_kept);
        assert_faithful(name, &original, &result);
    }
}

/// The settings are only in the first packet, whose picture is lost.
#[test]
fn settings_outlive_the_packet_that_had_them() {
    const PICTURES_LEFT: u64 = 6;
    let mut data = read("mpeg4/simple.avi");
    let places = |data: &[u8], code: u8| -> Vec<usize> {
        let found = data
            .windows(4)
            .enumerate()
            .filter(|(_, bytes)| **bytes == [0, 0, 1, code]);
        found.map(|(at, _)| at).collect()
    };
    // text takes the place of the second copy of the settings
    let (settings, group) = (places(&data, 0xB0)[1], places(&data, 0xB3)[1]);
    data[settings + 3] = 0xB2;
    data[settings + 4..group].fill(b'x');
    let healthy = data.clone();
    let picture = places(&data, 0xB6)[0];
    data[picture + 100..picture + 400].copy_from_slice(&noise(300, 5));
    let result = fixed(&data);
    assert_eq!((result.frames_kept, result.verified), (PICTURES_LEFT, true));
    assert_faithful("mpeg4/simple.avi", &healthy, &result);
}

#[test]
fn damaged_pictures_stay_on_request() {
    let mut data = read("h264/main_cabac_b.mp4");
    let start = data.len() / 2;
    data[start..start + 64].fill(0x55);
    let options = RepairOptions {
        keep_damaged: true,
        ..RepairOptions::default()
    };
    let Outcome::Repaired(result) = repair(&data, &options).unwrap() else {
        panic!("not repaired");
    };
    assert_eq!(
        (result.frames_kept, result.frames_lost, result.verified),
        (14, 0, false)
    );
}

#[test]
fn hostile_files_end_without_a_panic() {
    for (index, (name, _)) in SAMPLES.into_iter().enumerate() {
        let original = read(name);
        for seed in 0..4 {
            let mut data = original.clone();
            for (place, value) in noise(24, seed * 100 + index as u32).chunks(3).map(|bytes| {
                let place = usize::from(bytes[0]) * 256 + usize::from(bytes[1]);
                (place, bytes[2])
            }) {
                let place = place % data.len();
                data[place] = value;
            }
            let _outcome = repair(&data, &RepairOptions::default()).unwrap();
        }
    }
    assert!(matches!(
        fix(&noise(4096, 3)),
        Outcome::Unrecoverable(_) | Outcome::Unsupported(_)
    ));
}

#[test]
fn cancelled_repair_stops() {
    let options = RepairOptions::default();
    options.control.cancel();
    let mut data = read("mp4/audio_faststart.mp4");
    data.truncate(20_000);
    assert!(matches!(repair(&data, &options), Err(Error::Cancelled)));
}

#[test]
fn a_lost_index_is_rebuilt() {
    // parameter sets in the stream, guessed from the settings of the encoder, and taken from another file
    let samples = [
        ("h264/avc3_in_band.mp4", None),
        ("h264/main_cabac_b.mp4", None),
        ("h264/interlaced_cavlc.mp4", None),
        ("h264/high10.mp4", None),
        ("h264/scaling_matrix.mp4", None),
        ("mp4/audio_moov_last.mp4", None),
        ("hevc/open_gop.mp4", Some("hevc/open_gop.mp4")),
        ("hevc/main10.mp4", Some("hevc/main10.mp4")),
    ];
    for (name, reference) in samples {
        let original = read(name);
        let data = &original[..original.len() * 3 / 4];
        let options = RepairOptions {
            reference: reference.map(|name| Reference::new(&read(name), Limits::default()).unwrap()),
            threads: Threads::new(4),
            ..RepairOptions::default()
        };
        let Outcome::Repaired(result) = repair(data, &options).unwrap() else {
            panic!("{name} is not repaired");
        };
        assert_eq!(result.method, Method::IndexRebuilt, "{name}");
        assert_eq!(result.sound_lost, None, "{name}");
        assert!(reference.is_none() || !result.has_guessed_settings, "{name}");
        assert!(
            result.verified && result.frames_kept >= 7,
            "{name}: {}",
            result.frames_kept
        );
        assert_faithful(name, &original, &result);
    }
}

#[test]
fn settings_of_hevc_are_found_by_decoding() {
    for name in [
        "hevc/main.mp4",
        "hevc/main10.mp4",
        "hevc/open_gop.mp4",
        "hevc/slices.mp4",
    ] {
        let original = read(name);
        let options = RepairOptions {
            threads: Threads::new(4),
            ..RepairOptions::default()
        };
        let Outcome::Repaired(result) = repair(&original[..original.len() * 3 / 4], &options).unwrap() else {
            panic!("{name} is not repaired");
        };
        assert!(
            result.has_guessed_settings && result.verified && result.frames_kept >= 7,
            "{name}: {}",
            result.frames_kept
        );
        assert_faithful(name, &original, &result);
    }
}

#[test]
fn broken_settings_do_not_come_back() {
    const NAME: &str = "avi/audio_pcm.avi";
    const SETTINGS: [u8; 4] = [0, 0, 1, 0x67];
    const PICTURES_OF_FIRST_GROUP: u64 = 10;
    let original = read(NAME);
    let start = original
        .windows(SETTINGS.len())
        .position(|bytes| bytes == SETTINGS)
        .unwrap();
    for bit in 0..8 {
        let mut data = original.clone();
        // the profile, and the picture behind it, so that only the settings are left of its packet
        data[start + SETTINGS.len()] ^= 1 << bit;
        data[start + 1000] ^= 0x55;
        let result = fixed(&data);
        assert_eq!(result.frames_lost, PICTURES_OF_FIRST_GROUP, "bit {bit}");
        assert!(result.verified, "bit {bit}");
        assert_faithful(NAME, &original, &result);
    }
}

#[test]
fn whole_pictures_need_no_index() {
    const LEAST: u64 = 3;
    for name in [
        "prores/proxy.mov",
        "prores/alpha_4444.mov",
        "prores/interlaced.mov",
        "mjpeg/yuv422.mov",
        "dnxhd/lb.mov",
    ] {
        let original = read(name);
        let result = fixed(&original[..original.len() * 3 / 4]);
        assert_eq!(result.method, Method::IndexRebuilt, "{name}");
        assert!(
            result.verified && result.frames_kept >= LEAST,
            "{name}: {}",
            result.frames_kept
        );
        assert_faithful(name, &original, &result);
    }
}

/// Nothing in front of the next key picture can be decoded then, and the pictures shown before that one need the lost group.
/// Nothing but the first key picture cuts all ties, the others only say that decoding can start with them.
#[test]
fn a_lost_picture_costs_only_its_open_group() {
    const SECOND_PICTURE: usize = 9464;
    const NEXT_GROUP: usize = 10;
    let original = read("avi/open_gops.avi");
    let mut data = original.clone();
    data[SECOND_PICTURE] ^= 0x10;
    let result = fixed(&data);
    assert!(result.verified);
    let lost = frames(&original).len() - frames(&result.output.to_bytes()).len();
    assert!(lost < NEXT_GROUP, "{lost}");
    assert_faithful("open_gops", &original, &result);
}

#[test]
fn a_lost_first_picture_costs_only_its_group() {
    let samples = [
        ("h264/open_gop.mp4", 1000..2600, 16),
        ("mpegts/h264_open_gop.ts", 1500..3000, 20),
    ];
    for (name, lost, least) in samples {
        let original = read(name);
        let mut data = original.clone();
        data[lost].fill(0);
        let result = fixed(&data);
        assert!(result.verified, "{name}");
        assert!(result.frames_kept >= least, "{name}: {}", result.frames_kept);
        assert_faithful(name, &original, &result);
    }
}

#[test]
fn pictures_without_any_key_picture_are_no_result() {
    let mut data = read("h264/main_cabac_b.mp4");
    data[1000..2000].fill(0);
    assert!(matches!(fix(&data), Outcome::Unrecoverable(_)));
}

#[test]
fn a_shifted_index_is_corrected() {
    let original = read("mp4/audio_faststart.mp4");
    let middle = original.len() * 2 / 5;
    let longer = [&original[..middle], &[0x5A; 333], &original[middle..]].concat();
    let shorter = [&original[..middle], &original[middle + 500..]].concat();
    for (data, least) in [(longer, 24), (shorter, 14)] {
        let result = fixed(&data);
        assert_eq!(result.method, Method::Relinked);
        assert!(result.frames_kept >= least, "{}", result.frames_kept);
        assert!(result.other_packets > 40);
        assert_faithful("shifted", &original, &result);
    }
}

#[test]
fn a_wiped_file_header_costs_nothing() {
    const SIGNATURE: usize = 4;
    const HEADER: usize = 9;
    let original = read("flv/audio_aac.flv");
    let mut data = original.clone();
    data[SIGNATURE..HEADER].fill(0);
    let result = fixed(&data);
    assert_eq!(result.frames_kept, frames(&original).len() as u64);
    assert_faithful("flv/audio_aac.flv", &original, &result);
}

/// The one before the last is told to be as long as the first, so that two pictures at the start look like the lost ones.
#[test]
fn wiped_pictures_at_the_end_are_not_looked_for_at_the_start() {
    let original = read("mpeg4/four_vectors.mp4");
    let mut demuxer = containers::open(&original, Limits::default(), &Cancel::default()).unwrap();
    let places: Vec<_> = std::iter::from_fn(|| demuxer.next_packet().unwrap())
        .map(|packet| packet.offset as usize..packet.offset as usize + packet.data.len())
        .collect();
    let kept = places.len() - 2;
    let mut data = original.clone();
    data[places[kept].start..places[kept + 1].end].fill(0);
    let sizes = original.windows(4).position(|kind| kind == b"stsz").unwrap() + 16;
    data[sizes + kept * 4..][..4].copy_from_slice(&(places[0].len() as u32).to_be_bytes());
    let result = fixed(&data);
    assert_eq!(result.method, Method::Rewritten);
    assert_eq!(result.frames_kept, kept as u64);
    assert_faithful("wiped", &original, &result);
}

/// Codecs without the lengths of H.264 are known by how their samples begin.
#[test]
fn an_index_in_front_of_longer_data_is_corrected_for_other_codecs() {
    const EXTRA: usize = 333;
    for (name, least) in [("mjpeg/yuv422.mov", 6), ("prores/proxy.mov", 4), ("av1/aom.mp4", 1)] {
        let original = read(name);
        let name_at = original.windows(4).position(|kind| kind == b"mdat").unwrap();
        let size_at = name_at - 4;
        let size = u32::from_be_bytes(*original[size_at..].first_chunk().unwrap());
        let middle = name_at + size as usize / 2;
        let mut data = [&original[..middle], &[0x5A; EXTRA], &original[middle..]].concat();
        data[size_at..name_at].copy_from_slice(&(size + EXTRA as u32).to_be_bytes());
        let result = fixed(&data);
        assert_eq!(result.method, Method::Relinked, "{name}");
        assert!(result.frames_kept >= least, "{name}: {}", result.frames_kept);
    }
}

/// The tables of an index that tell where the samples of the video lie, damaged in the middle or from the start.
#[test]
fn pictures_are_found_around_a_damaged_index() {
    const NAME: usize = 4;
    for (name, sound) in [
        ("mp4/audio_faststart.mp4", 40),
        ("hevc/open_gop.mp4", 0),
        ("prores/proxy.mov", 0),
    ] {
        let original = read(name);
        let all = frames(&original).len() as u64;
        // version, flags and count of the entries, and the common size of all samples
        for (table, head) in [(b"stsz", 12), (b"stco", 8), (b"stsc", 8)] {
            let name_at = original.windows(NAME).position(|kind| kind == table).unwrap();
            let size = u32::from_be_bytes(*original[name_at - NAME..].first_chunk().unwrap()) as usize;
            let entries = name_at + NAME + head..name_at - NAME + size;
            for (start, filling) in [
                (entries.start, 0xA5),
                (entries.start, 0),
                (entries.start + entries.len() / 8 * 4, 0xA5),
            ] {
                let mut data = original.clone();
                data[start..entries.end].fill(filling);
                let name = format!("{name}, {} from {start} with {filling}", String::from_utf8_lossy(table));
                let result = match fix(&data) {
                    Outcome::Repaired(result) => result,
                    // the damage did not reach an entry that counts
                    Outcome::Intact => continue,
                    other => panic!("{name}: {other:?}"),
                };
                assert!(result.verified, "{name}");
                assert_eq!(result.frames_kept, all, "{name}: {}", result.method);
                assert!(result.other_packets >= sound, "{name}: {}", result.other_packets);
                assert_faithful(&name, &original, &result);
            }
        }
    }
}

/// The checksums of Ogg pages and Matroska clusters tell where a single wrong byte is.
#[test]
fn a_single_wrong_byte_costs_nothing_where_a_checksum_covers_it() {
    const DISTANCE: usize = 997;
    for name in ["ogg/vp8.ogg", "mkv/clusters.mkv"] {
        let original = read(name);
        let expected = frames(&original);
        let places = (original.len() / 4..original.len() * 9 / 10).step_by(DISTANCE);
        let attempts = places.len();
        let whole = places
            .filter(|&at| {
                let mut data = original.clone();
                data[at] ^= 0x24;
                let Outcome::Repaired(result) = fix(&data) else {
                    return false;
                };
                let kept = frames(&result.output.to_bytes());
                let same = |(new, old): (&Frame, &Frame)| new.planes == old.planes;
                kept.len() == expected.len() && kept.iter().zip(&expected).all(same)
            })
            .count();
        assert!(whole * 10 >= attempts * 9, "{name}: {whole} of {attempts}");
    }
}

/// Pictures of a file in the order in which they are shown.
fn shown(data: &[u8]) -> Vec<Frame> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    std::iter::from_fn(|| reader.next_frame().unwrap())
        .map(|(_, frame)| frame)
        .collect()
}

#[test]
fn single_wrong_bytes_in_the_movie_box_cost_nothing() {
    let data = read("mp4/audio_moov_last.mp4");
    let whole = shown(&data);
    let place = |name: &[u8]| data.windows(name.len()).position(|found| found == name).unwrap();
    // the last one gives the first picture the time of another
    let fields = [
        ("name of a track", place(b"trak")),
        ("size of the media", place(b"mdia") - 2),
        ("handler", place(b"hdlr") + 12),
        ("name of the codec", place(b"stsd") + 17),
        ("chunks", place(b"stsc") + 27),
        ("time scale", place(b"mdhd") + 17),
        ("order of the pictures", place(b"ctts") + 14),
    ];
    for (name, at) in fields {
        for mask in [0x01, 0x80, 0xFF] {
            let mut broken = data.clone();
            broken[at] ^= mask;
            let result = fixed(&broken);
            assert_eq!(
                (result.frames_kept, result.sound_lost),
                (25, Some(0)),
                "{name} {mask:#x}"
            );
            let repaired = result.output.to_bytes();
            assert_eq!(
                check(&repaired, &CheckOptions::default()).unwrap().verdict,
                Verdict::Intact,
                "{name} {mask:#x}"
            );
            assert!(shown(&repaired) == whole, "{name} {mask:#x}");
        }
    }
}
