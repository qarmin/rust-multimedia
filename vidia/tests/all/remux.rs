//! Every sample copied into files of other containers without encoding anything.
#![cfg(all(feature = "convert", feature = "check", feature = "containers", feature = "codecs"))]

use std::{
    collections::hash_map::DefaultHasher,
    fs,
    hash::{Hash, Hasher},
    path::Path,
    time::Duration,
};

use vidia::{
    Cancel, ContainerFormat, Control, Error, Limits, VideoReader,
    check::{CheckOptions, Verdict, check},
    containers,
    edit::{JoinOptions, Precision, TrimOptions, join, trim},
    media::{Orientation, Rotation, Track, TrackKind},
};

use crate::support::{corpus, samples_with};

const CONTAINERS: [ContainerFormat; 2] = [ContainerFormat::Matroska, ContainerFormat::Mp4];
/// Matroska has whole milliseconds, on both sides of a difference.
const TOLERANCE: f64 = 0.0021;

struct Seen {
    times: Vec<f64>,
    pictures: Vec<u64>,
}

fn seen(data: &[u8]) -> Result<Seen, Error> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default())?;
    let mut seen = Seen {
        times: Vec::new(),
        pictures: Vec::new(),
    };
    while let Some((time, frame)) = reader.next_frame()? {
        let mut hasher = DefaultHasher::new();
        frame.to_bytes().hash(&mut hasher);
        seen.times.push(time);
        seen.pictures.push(hasher.finish());
    }
    Ok(seen)
}

fn copied(data: &[u8], container: ContainerFormat, mut options: TrimOptions) -> Result<Vec<u8>, Error> {
    options.container = Some(container);
    let mut file = Vec::new();
    trim(data, &options)?.write_to(&mut file, &Control::default())?;
    Ok(file)
}

fn is_intact(data: &[u8]) -> bool {
    check(data, &CheckOptions::default()).is_ok_and(|report| report.verdict == Verdict::Intact)
}

fn sample(name: &str) -> Vec<u8> {
    fs::read(corpus().join(name)).unwrap()
}

fn main_video(data: &[u8]) -> Track {
    let demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let mut tracks = demuxer.info().tracks.iter();
    tracks.find(|track| track.video().is_some()).unwrap().clone()
}

fn compare(path: &Path, data: &[u8], container: ContainerFormat) -> Result<(), Error> {
    let file = copied(data, container, TrimOptions::default())?;
    assert_eq!(ContainerFormat::detect(&file), Some(container));
    let name = format!("{} in {container}", path.display());
    let (old, new) = (seen(data)?, seen(&file).unwrap());
    assert!(old.pictures == new.pictures, "{name}: other pictures");
    assert!(
        new.times.is_sorted_by(|a, b| a < b),
        "{name}: times do not rise: {:?}",
        new.times
    );
    // others count the packets, not the pictures in them
    let has_times = !matches!(
        ContainerFormat::detect(data),
        Some(ContainerFormat::Avi | ContainerFormat::Asf | ContainerFormat::MpegPs)
    );
    let starts = (old.times[0], new.times[0]);
    let mut late = old
        .times
        .iter()
        .zip(&new.times)
        .map(|(old, new)| (new - starts.1) - (old - starts.0));
    if has_times {
        assert!(
            late.all(|late| late.abs() < TOLERANCE),
            "{name}: {:?} for {:?}",
            new.times,
            old.times
        );
    }
    assert!(!is_intact(data) || is_intact(&file), "{name} is damaged");
    let (old, new) = (main_video(data), main_video(&file));
    let (old, new) = (old.video().unwrap(), new.video().unwrap());
    assert_eq!(
        (old.orientation, old.scanning),
        (new.orientation, new.scanning),
        "{name}"
    );
    Ok(())
}

#[test]
fn pictures_stay_in_other_containers() {
    let mut copied = [0; 2];
    for (path, _) in samples_with("frames") {
        let data = fs::read(&path).unwrap();
        for (container, copied) in CONTAINERS.into_iter().zip(&mut copied) {
            if ContainerFormat::detect(&data) == Some(container) {
                continue;
            }
            match compare(&path, &data, container) {
                Ok(()) => *copied += 1,
                Err(Error::Unsupported(_)) => {}
                Err(error) => panic!("{} into {container}: {error}", path.display()),
            }
        }
    }
    assert!(
        copied.iter().all(|&copied| copied > 30),
        "only {copied:?} files were copied"
    );
}

#[test]
fn old_containers_have_pictures_in_their_order() {
    for name in [
        "avi/audio_mp3.avi",
        "mpegps/h264.vob",
        "asf/h264.wmv",
        "mpeg4/packed.avi",
        "mpeg4/smallest.mp4",
        "flv/audio_aac.flv",
        "bare/bidirectional.m1v",
        "bare/interlaced.m2v",
        "bare/main.hevc",
        "bare/quarter_samples.m4v",
        "bare/slices.h264",
        "bare/aom.obu",
        "av1/aom_screen.ivf",
    ] {
        for container in CONTAINERS {
            compare(Path::new(name), &sample(name), container).unwrap();
        }
    }
}

#[test]
fn parts_are_shown_from_their_start() {
    let data = sample("mpegts/h264_open_gop.ts");
    let whole = seen(&data).unwrap();
    let start = whole.times[0];
    let part = Duration::from_millis(500)..Duration::from_millis(800);
    for (container, precision) in [
        (ContainerFormat::Matroska, Precision::KeyPicture),
        (ContainerFormat::Mp4, Precision::KeyPicture),
        (ContainerFormat::Mp4, Precision::Exact),
    ] {
        let mut options = TrimOptions::keep([part.clone()]);
        options.precision = precision;
        let file = copied(&data, container, options).unwrap();
        let mut new = seen(&file).unwrap();
        // what others refer to is in the file, but not shown
        let hidden = new.times.iter().filter(|&&time| time < 0.0).count();
        assert_eq!(hidden > 0, precision == Precision::Exact, "{container}");
        new.times.drain(..hidden);
        new.pictures.drain(..hidden);
        let first = whole
            .pictures
            .iter()
            .position(|picture| *picture == new.pictures[0])
            .unwrap();
        assert_eq!(
            whole.pictures[first..first + new.pictures.len()],
            new.pictures,
            "{container}"
        );
        if precision == Precision::Exact {
            assert!((whole.times[first] - start - part.start.as_secs_f64()).abs() < 0.021);
            assert!(new.times[0].abs() < TOLERANCE, "{:?}", new.times);
        }
        assert!(is_intact(&file), "{container}");
    }
    let mut options = TrimOptions::keep([part]);
    options.precision = Precision::Exact;
    let refused = copied(&data, ContainerFormat::Matroska, options);
    assert!(matches!(refused, Err(Error::Unsupported(_))));
}

#[test]
fn matroska_takes_codecs_without_an_id_of_their_own() {
    for (name, stored) in [
        ("prores/proxy.mov", &b"apco"[..]),
        ("dnxhd/444.mov", b"AVd"),
        ("h263/groups.mov", b"H263"),
        ("h263/sorenson.flv", b"FLV1"),
    ] {
        let data = sample(name);
        compare(Path::new(name), &data, ContainerFormat::Matroska).unwrap();
        let file = copied(&data, ContainerFormat::Matroska, TrimOptions::default()).unwrap();
        let codec = |data: &[u8]| main_video(data).video().unwrap().codec;
        assert_eq!(codec(&file), codec(&data), "{name}");
        assert!(contains(&file, stored), "{name}");
    }
}

#[test]
fn mp4_takes_what_studios_and_old_phones_use() {
    let in_matroska = |name: &str| copied(&sample(name), ContainerFormat::Matroska, TrimOptions::default()).unwrap();
    for (name, data, stored) in [
        ("prores/proxy.mov", in_matroska("prores/proxy.mov"), &b"apco"[..]),
        ("dnxhd/444.mov", in_matroska("dnxhd/444.mov"), b"AVdh"),
        ("h263/groups.mov", in_matroska("h263/groups.mov"), b"d263"),
        ("mxf/clip.mxf", sample("mxf/clip.mxf"), b"AVd"),
        ("dv/home_50.dv", sample("dv/home_50.dv"), b"dvcp"),
        ("dv/home_60.avi", sample("dv/home_60.avi"), b"dvc "),
        ("dv/dvcpro.mov", in_matroska("dv/dvcpro.mov"), b"dvpp"),
        ("dv/dvcpro50.mov", in_matroska("dv/dvcpro50.mov"), b"dv5n"),
        ("dv/high_720.mov", in_matroska("dv/high_720.mov"), b"dvhp"),
    ] {
        compare(Path::new(name), &data, ContainerFormat::Mp4).unwrap();
        let file = copied(&data, ContainerFormat::Mp4, TrimOptions::default()).unwrap();
        assert!(contains(&file, stored), "{name}");
    }
}

#[test]
fn a_lone_picture_keeps_its_length() {
    const ONE_OF_60_FIELDS: Duration = Duration::from_nanos(33_366_666);
    let file = copied(&sample("dv/home_60.avi"), ContainerFormat::Mp4, TrimOptions::default());
    let length = main_video(&file.unwrap()).duration.unwrap();
    assert!(
        length.abs_diff(ONE_OF_60_FIELDS) < Duration::from_micros(1),
        "{length:?}"
    );
}

#[test]
fn sound_comes_along() {
    for name in [
        "mpegts/hevc.ts",
        "flv/audio_aac.flv",
        "avi/audio_mp3.avi",
        "mkv/audio_opus.mkv",
    ] {
        let data = sample(name);
        for container in CONTAINERS {
            if ContainerFormat::detect(&data) == Some(container) {
                continue;
            }
            let file = copied(&data, container, TrimOptions::default()).unwrap();
            let demuxer = containers::open(&file, Limits::default(), &Cancel::default()).unwrap();
            let kinds = demuxer
                .info()
                .tracks
                .iter()
                .map(|track| matches!(track.kind, TrackKind::Audio { .. }));
            assert_eq!(kinds.filter(|&is_sound| is_sound).count(), 1, "{name} in {container}");
        }
    }
}

#[test]
fn what_has_no_place_is_refused() {
    for (name, container) in [
        ("msmpeg4/v3.avi", ContainerFormat::Mp4),
        ("avi/audio_mp3.avi", ContainerFormat::Flv),
    ] {
        let result = copied(&sample(name), container, TrimOptions::default());
        assert!(matches!(result, Err(Error::Unsupported(_))), "{name}");
    }
}

/// Bytes of every track of sound, without a word about how they are divided into packets.
fn sounds(data: &[u8]) -> Vec<Vec<u8>> {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let tracks = demuxer.info().tracks.iter();
    let audio = tracks.filter(|track| matches!(track.kind, TrackKind::Audio { .. }));
    let mut sounds: Vec<_> = audio.map(|track| (track.id, Vec::new())).collect();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        if let Some((_, bytes)) = sounds.iter_mut().find(|(id, _)| *id == packet.track) {
            bytes.extend_from_slice(&packet.data);
        }
    }
    sounds.into_iter().map(|(_, bytes)| bytes).collect()
}

fn contains(data: &[u8], wanted: &[u8]) -> bool {
    data.windows(wanted.len()).any(|part| part == wanted)
}

#[test]
fn sound_subtitles_and_labels_go_there_and_back() {
    let data = sample("remux/everything.mkv");
    let known = sounds(&data);
    assert_eq!(known.len(), 4);
    let mp4 = copied(&data, ContainerFormat::Mp4, TrimOptions::default()).unwrap();
    let mkv = copied(&mp4, ContainerFormat::Matroska, TrimOptions::default()).unwrap();
    for (name, file, language) in [("MP4", &mp4, &b"\x10\xb5"[..]), ("Matroska", &mkv, b"ger")] {
        assert!(sounds(file) == known, "{name}");
        assert!(contains(file, language), "{name}");
        for text in ["Ćma", "Świt", "Dusk", "Second voice", "Zażółć gęślą", "jaźń"] {
            assert!(contains(file, text.as_bytes()), "{text} in {name}");
        }
        assert!(is_intact(file), "{name}");
    }
}

#[test]
fn chapters_of_a_part_move() {
    let mp4 = copied(
        &sample("remux/everything.mkv"),
        ContainerFormat::Mp4,
        TrimOptions::default(),
    )
    .unwrap();
    let options = TrimOptions::keep([Duration::from_millis(170)..Duration::from_millis(320)]);
    let mut part = Vec::new();
    trim(&mp4, &options)
        .unwrap()
        .write_to(&mut part, &Control::default())
        .unwrap();
    // the part begins with the key picture of 160 ms
    assert!(contains(&part, b"\x01\0\0\0\0\0\0\0\x01\0\0\0\0\0\0\0\0\x04Dusk"));
    assert!(!contains(&part, "Świt".as_bytes()));
}

#[test]
fn every_joined_file_brings_its_chapters() {
    let mkv = sample("remux/everything.mkv");
    let mp4 = copied(&mkv, ContainerFormat::Mp4, TrimOptions::default()).unwrap();
    for (name, file) in [("Matroska", &mkv), ("MP4", &mp4)] {
        let mut joined = Vec::new();
        join(&[&file[..]; 2], &JoinOptions::default())
            .unwrap()
            .write_to(&mut joined, &Control::default())
            .unwrap();
        for title in ["Świt", "Dusk"] {
            let count = |file: &[u8]| {
                file.windows(title.len())
                    .filter(|text| *text == title.as_bytes())
                    .count()
            };
            assert_eq!(count(&joined), 2 * count(file), "{title} in {name}");
        }
    }
}

/// Seconds where the packets of the tracks of sound begin, by their content.
fn sound_times(data: &[u8]) -> Vec<Vec<(Vec<u8>, Option<f64>)>> {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
    let tracks = demuxer.info().tracks.iter();
    let audio = tracks.filter(|track| matches!(track.kind, TrackKind::Audio { .. }));
    let mut sounds: Vec<_> = audio.map(|track| (track.id, track.time_base, Vec::new())).collect();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        if let Some((_, base, packets)) = sounds.iter_mut().find(|(id, ..)| *id == packet.track) {
            packets.push((packet.data.to_vec(), packet.pts.map(|pts| base.seconds(pts))));
        }
    }
    sounds.into_iter().map(|(.., packets)| packets).collect()
}

/// Only the first packet of a page has a time there.
#[test]
fn sound_of_ogg_gets_its_times() {
    /// Opus counts what comes before the beginning of its sound.
    const LEADS: [f64; 2] = [0.0, 0.0065];
    let data = sample("remux/vorbis_opus.ogv");
    let old = sound_times(&data);
    assert_eq!(old.len(), 2);
    // key pictures are 0.4 s apart
    for (start, shown, least) in [(0.0, 0.0, 90), (0.5, 0.4, 70)] {
        let options = TrimOptions::keep([Duration::from_secs_f64(start)..Duration::MAX]);
        let file = copied(&data, ContainerFormat::Matroska, options).unwrap();
        assert!(is_intact(&file));
        let new = sound_times(&file);
        assert_eq!(new.len(), old.len());
        for ((old, new), lead) in old.iter().zip(&new).zip(LEADS) {
            assert!(new.len() >= least, "{start}: {}", new.len());
            let skipped = old.len() - new.len();
            let mut told = 0;
            for ((old_data, old_time), (new_data, new_time)) in old.iter().skip(skipped).zip(new) {
                assert!(old_data == new_data);
                let (Some(old), Some(new)) = (old_time, new_time) else {
                    continue;
                };
                told += 1;
                let distance = (old - lead - shown - new).abs();
                assert!(distance <= TOLERANCE, "{start}: {old} became {new}");
            }
            assert!(told > 0);
        }
    }
}

#[test]
fn bare_streams_can_be_cut() {
    for name in [
        "bare/slices.h264",
        "bare/main.hevc",
        "bare/interlaced.m2v",
        "bare/aom.obu",
    ] {
        let data = sample(name);
        let whole = seen(&data).unwrap();
        let count = whole.pictures.len();
        assert!(whole.times.is_sorted_by(|a, b| a < b), "{name}: {:?}", whole.times);
        let mut file = Vec::new();
        let options = TrimOptions::keep([Duration::ZERO..Duration::from_secs_f64(whole.times[count / 2])]);
        let trimmed = trim(&data, &options).unwrap();
        trimmed.write_to(&mut file, &Control::default()).unwrap();
        let part = seen(&file).unwrap();
        assert_eq!(part.pictures, whole.pictures[..part.pictures.len()], "{name}");
        assert!(
            (count / 2..count).contains(&part.pictures.len()),
            "{name}: {}",
            part.pictures.len()
        );
        assert!(is_intact(&file), "{name}");
    }
}

#[test]
fn bare_streams_get_the_rate_that_is_asked_for() {
    let options = |rate| TrimOptions {
        frame_rate: Some(rate),
        ..TrimOptions::default()
    };
    for name in ["bare/quarter_samples.m4v", "bare/interlaced.m2v", "bare/aom.obu"] {
        let data = sample(name);
        for container in [ContainerFormat::Mp4, ContainerFormat::Matroska] {
            let file = copied(&data, container, options((12, 1))).unwrap();
            let seen_new = seen(&file).unwrap();
            assert_eq!(seen_new.pictures, seen(&data).unwrap().pictures, "{name}");
            let steps = seen_new.times.windows(2).map(|pair| pair[1] - pair[0]);
            let is_right = |step: f64| (step * 12.0 - 1.0).abs() < 0.02;
            assert!(steps.into_iter().all(is_right), "{name}: {:?}", seen_new.times);
        }
        assert!(copied(&data, ContainerFormat::Mp4, options((0, 1))).is_err(), "{name}");
    }
    let with_times = sample("mp4/rotated.mp4");
    let refused = copied(&with_times, ContainerFormat::Matroska, options((12, 1)));
    assert!(matches!(refused, Err(Error::Unsupported(_))));
}

/// MP4 -> Matroska -> MP4, both of which describe the way in which pictures are turned on their own.
#[test]
fn turned_and_mirrored_videos_stay_so() {
    const ONE: i32 = 1 << 16;
    let mut data = sample("mp4/rotated.mp4");
    let header = data.windows(4).position(|name| name == b"tkhd").unwrap();
    let matrix = header + 4 + 40;
    let cases = [
        ([1, 0, 0, 1], Orientation::UPRIGHT),
        ([0, 1, -1, 0], Orientation::turned(Rotation::Clockwise90)),
        ([-1, 0, 0, -1], Orientation::turned(Rotation::Half)),
        ([0, -1, 1, 0], Orientation::turned(Rotation::Clockwise270)),
        ([-1, 0, 0, 1], Orientation::mirrored(Rotation::None)),
        ([0, -1, -1, 0], Orientation::mirrored(Rotation::Clockwise90)),
        ([1, 0, 0, -1], Orientation::mirrored(Rotation::Half)),
        ([0, 1, 1, 0], Orientation::mirrored(Rotation::Clockwise270)),
    ];
    for (values, orientation) in cases {
        for (value, place) in values.iter().zip([0, 4, 12, 16]) {
            data[matrix + place..][..4].copy_from_slice(&(value * ONE).to_be_bytes());
        }
        let matroska = copied(&data, ContainerFormat::Matroska, TrimOptions::default()).unwrap();
        let mp4 = copied(&matroska, ContainerFormat::Mp4, TrimOptions::default()).unwrap();
        for file in [&data, &matroska, &mp4] {
            assert_eq!(main_video(file).video().unwrap().orientation, orientation);
        }
        assert_eq!(seen(&data).unwrap().pictures, seen(&mp4).unwrap().pictures);
    }
}

/// Players take AAC in a program stream for MPEG audio when the map is missing.
#[test]
fn the_map_of_a_program_stream_stays() {
    const PACK_BYTES: usize = 14;
    const MAP: [u8; 24] = [
        0, 0, 1, 0xBC, 0, 18, 0xE1, 0xFF, 0, 0, 0, 8, 0x0F, 0xC0, 0, 0, 0x02, 0xE0, 0, 0, 0x60, 0x6F, 0xEC, 0xEA,
    ];
    let source = std::fs::read(corpus().join("mpegps/mpeg2.vob")).unwrap();
    let (pack, rest) = source.split_at(PACK_BYTES);
    let copy = |map: &[u8]| {
        let data = [pack, map, rest].concat();
        let mut file = Vec::new();
        let trimmed = trim(&data, &TrimOptions::default()).unwrap();
        trimmed.write_to(&mut file, &Control::default()).unwrap();
        file
    };
    let count = |data: &[u8]| data.windows(MAP.len()).filter(|bytes| *bytes == MAP).count();
    assert!(count(&copy(&MAP)) > 0);
    let mut damaged = MAP;
    damaged[12] = 0x11;
    assert!(copy(&damaged) == copy(&[]));
}

/// Sound of telephones and without compression has no settings in FLV, only a byte in front of every packet.
#[test]
fn old_sound_of_flv_goes_into_matroska() {
    const HEADER: usize = 13;
    const TAG_HEADER: usize = 11;
    const SOUND: u8 = 8;
    let source = sample("flv/hevc.flv");
    // as much as goes with a picture
    for (mark, bytes) in [(0x72_u8, 320), (0x82, 320), (0x3E, 3528)] {
        let mut data = source[..HEADER].to_vec();
        let mut expected = Vec::new();
        let mut rest = &source[HEADER..];
        let mut last_time = None;
        while let [_, a, b, c, ..] = *rest {
            let size = u32::from_be_bytes([0, a, b, c]) as usize + TAG_HEADER + 4;
            let (tag, next) = rest.split_at(size);
            rest = next;
            data.extend_from_slice(tag);
            let time = &tag[4..8];
            if last_time.replace(time) == Some(time) {
                continue;
            }
            let body: Vec<_> = (0..bytes).map(|index| (index + expected.len() / 7) as u8).collect();
            let header = [&[SOUND], &(bytes as u32 + 1).to_be_bytes()[1..], time, &[0; 3]].concat();
            data.extend([&header, &[mark][..], &body].concat());
            data.extend(((TAG_HEADER + 1 + bytes) as u32).to_be_bytes());
            expected.extend(body);
        }
        assert_eq!(sounds(&data), [expected.clone()]);
        let file = copied(&data, ContainerFormat::Matroska, TrimOptions::default()).unwrap();
        assert!(sounds(&file) == [expected], "{mark:#x}");
        let kind = |data: &[u8]| {
            let demuxer = containers::open(data, Limits::default(), &Cancel::default()).unwrap();
            let mut tracks = demuxer.info().tracks.iter().map(|track| track.kind.clone());
            tracks.find(|kind| matches!(kind, TrackKind::Audio { .. }))
        };
        assert_eq!(kind(&file), kind(&data), "{mark:#x}");
    }
}

/// Frames of DTS lie across the packets of a DVD, each of which begins with a header of its own.
#[test]
fn dts_goes_into_matroska() {
    const SYNC: [u8; 4] = [0x7F, 0xFE, 0x80, 0x01];
    const SAMPLES: f64 = 512.0;
    const RATE: f64 = 44_100.0;
    for (name, header) in [("remux/dts.ts", 0), ("remux/dts.vob", 4)] {
        let data = sample(name);
        let old: Vec<u8> = sound_packets(&data)
            .iter()
            .flat_map(|(packet, _)| packet[header..].to_vec())
            .collect();
        let file = copied(&data, ContainerFormat::Matroska, TrimOptions::default()).unwrap();
        let new = sound_packets(&file);
        assert!(new.len() > 20, "{name}: {}", new.len());
        for (index, (frame, time)) in new.iter().enumerate() {
            assert!(frame.starts_with(&SYNC), "{name}: frame {index}");
            let expected = new[0].1.unwrap() + index as f64 * SAMPLES / RATE;
            assert!((time.unwrap() - expected).abs() < TOLERANCE, "{name}: frame {index}");
        }
        let new: Vec<u8> = new.into_iter().flat_map(|(frame, _)| frame).collect();
        assert!(contains(&old, &new), "{name}");
        assert!(old.len() - new.len() < 2000, "{name}: {} of {}", new.len(), old.len());
        let result = copied(&data, ContainerFormat::Mp4, TrimOptions::default());
        assert!(matches!(result, Err(Error::Unsupported(_))), "{name}");
    }
}

/// GStreamer writes a block without data where its sound has a gap, a packet of nothing would be damage elsewhere.
#[test]
fn gaps_of_matroska_are_no_packets_of_mp4() {
    const VOID: u8 = 0xEC;
    let mut data = sample("mkv/audio_opus.mkv");
    let block = [0xA3, 0xC9, 0x82, 0x00, 0x15, 0x80];
    let at = data.windows(block.len()).position(|bytes| bytes == block).unwrap();
    let body = usize::from(block[1] & 0x7F);
    let left = body - block.len();
    let header = block.len() - 2;
    data[at + 1] = 0x80 | header as u8;
    data[at + block.len()] = VOID;
    data[at + block.len() + 1] = 0x80 | left as u8;
    data[at + block.len() + 2..][..left].fill(0);

    let old = sound_packets(&data);
    let empty = old.iter().position(|(packet, _)| packet.is_empty()).unwrap();
    let new = sound_packets(&copied(&data, ContainerFormat::Mp4, TrimOptions::default()).unwrap());
    let expected: Vec<_> = old.iter().filter(|(packet, _)| !packet.is_empty()).collect();
    assert_eq!(new.len(), expected.len());
    for ((packet, _), (wanted, _)) in new.iter().zip(expected) {
        assert_eq!(packet, wanted);
    }
    let step = |times: &[(Vec<u8>, Option<f64>)], from: usize, to: usize| times[to].1.unwrap() - times[from].1.unwrap();
    let (gap, expected) = (step(&new, empty - 1, empty), step(&old, empty - 1, empty + 1));
    assert!((gap - expected).abs() < TOLERANCE, "{gap} instead of {expected}");
}

/// Of the first track of sound, also when its codec is not known.
fn sound_packets(data: &[u8]) -> Vec<(Vec<u8>, Option<f64>)> {
    sound_times(data).swap_remove(0)
}
