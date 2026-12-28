use std::{fs, path::Path};

use super::*;

const WANTED: [f64; 4] = [0.1, 0.33, 0.6, 0.95];

fn frames(data: &[u8], wanted: Option<&[f64]>) -> Vec<(f64, Frame)> {
    let mut reader = VideoReader::open(data, Limits::default(), &Cancel::default()).unwrap();
    if let Some(wanted) = wanted {
        reader.want_shown(wanted.to_vec(), false);
    }
    std::iter::from_fn(|| reader.next_frame().unwrap()).collect()
}

fn shown(frames: &[(f64, Frame)], wanted: f64) -> &(f64, Frame) {
    let behind = frames.iter().position(|(time, _)| *time > wanted);
    &frames[behind.unwrap_or(frames.len()).saturating_sub(1)]
}

fn samples() -> impl Iterator<Item = std::path::PathBuf> {
    let folders = ["h264", "hevc", "av1", "vp9", "mpegts", "mpeg4", "mpeg2", "avi", "mkv"];
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    folders.into_iter().flat_map(move |folder| {
        let entries = fs::read_dir(corpus.join(folder)).unwrap();
        entries.map(|entry| entry.unwrap().path()).filter(|path| {
            let extension = path.extension().unwrap_or_default().to_string_lossy();
            !["packets", "frames", "blocks"].contains(&extension.as_ref())
        })
    })
}

#[test]
fn a_seek_to_where_all_is_lost_shows_the_last_frame_before() {
    let mut data = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/similar/first.mp4")).unwrap();
    // the table with the places of all frames is behind the data
    let (start, end) = (data.len() / 4, memchr::memmem::find(&data, b"moov").unwrap());
    data[start..end].fill(0xFF);
    let all = frames(&data, None);
    let (last_time, last) = all.last().unwrap();
    let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
    for seconds in [last_time + 0.5, 9.0] {
        let shown = reader.frame_at(seconds).unwrap().unwrap();
        assert_eq!(shown.pts, last.pts, "at {seconds}");
    }
}

#[test]
fn a_table_that_names_predicted_pictures_does_not_mislead() {
    const ENTRIES_AT: usize = 12;
    let mut data = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/similar/first.mp4")).unwrap();
    let expected = frames(&data, None);
    let table = memchr::memmem::find(&data, b"stss").unwrap();
    let entries = data[table + ENTRIES_AT..].as_chunks_mut::<4>().0;
    // the first five are 1, 11, 21, 41 and 61, the one with 41 stays right
    for wrong in [1, 2, 4] {
        entries[wrong] = (u32::from_be_bytes(entries[wrong]) + 3).to_be_bytes();
    }
    let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
    for (time, frame) in &expected {
        let got = reader.frame_at(time + 0.001).unwrap().unwrap();
        assert!(got.planes == frame.planes, "at {time}");
    }
    reader.seek(expected.last().unwrap().0).unwrap();
    let start = reader.next_frame().unwrap().unwrap().0;
    assert!(start > expected[30].0, "all from the start");
    while let Some((_, frame)) = reader.next_key_frame(0.0).unwrap() {
        assert!(!frame.damaged);
    }
}

#[test]
fn the_shown_frame_is_the_same_without_those_before() {
    const STEP: f64 = 0.11;
    const STEPS: u32 = 5;
    let (mut plain, mut short) = (0, 0);
    for path in samples() {
        let data = fs::read(&path).unwrap();
        let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
        for seconds in (0..STEPS).map(|step| f64::from(step) * STEP) {
            let mut rest = |is_short| {
                if is_short {
                    reader.seek_to_shown(seconds).unwrap();
                } else {
                    reader.seek(seconds).unwrap();
                }
                let frames: Vec<_> = std::iter::from_fn(|| reader.next_frame().unwrap()).collect();
                let behind = frames.iter().position(|(time, _)| *time > seconds);
                let shown = behind.unwrap_or(frames.len()).saturating_sub(1);
                (frames, shown)
            };
            let ((expected, before), (got, fewer)) = (rest(false), rest(true));
            (plain, short) = (plain + before, short + fewer);
            assert!(expected[before..] == got[fewer..], "{} at {seconds}", path.display());
        }
    }
    assert!(short < plain, "{short} of {plain}");
}

#[test]
fn wanted_frames_are_the_same_without_the_others() {
    let mut saved = 0;
    for path in samples() {
        let data = fs::read(&path).unwrap();
        let (all, some) = (frames(&data, None), frames(&data, Some(&WANTED)));
        saved += all.len() - some.len();
        for wanted in WANTED {
            let (expected, got) = (shown(&all, wanted), shown(&some, wanted));
            assert_eq!(expected.0.to_bits(), got.0.to_bits(), "{} at {wanted}", path.display());
            assert!(expected.1.planes == got.1.planes, "{} at {wanted}", path.display());
        }
    }
    assert!(saved > 0);
}

#[test]
fn pictures_of_containers_that_count_packets_are_shown_in_order() {
    const SAMPLES: [&str; 5] = [
        "avi/audio_mp3.avi",
        "avi/audio_pcm.avi",
        "avi/open_gops.avi",
        "asf/open_gops.asf",
        "asf/h264.wmv",
    ];
    const MOST_ROUNDING: f64 = 0.002;
    for name in SAMPLES {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus").join(name);
        let data = fs::read(&path).unwrap();
        let all = frames(&data, None);
        let told = fs::read_to_string(format!("{}.frames", path.display())).unwrap();
        let told: Vec<f64> = told
            .lines()
            .map(|line| line.split('\t').next().unwrap().parse::<f64>().unwrap() / 1e6)
            .collect();
        assert_eq!(all.len(), told.len(), "{name}");
        // ffmpeg counts the delay of its decoder in
        let delay = told[0] - all[0].0;
        for ((time, _), told) in all.iter().zip(&told) {
            assert!((time + delay - told).abs() < MOST_ROUNDING, "{name}: {time} and {told}");
        }
        let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
        for (time, frame) in &all {
            let got = reader.frame_at(time + 0.001).unwrap().unwrap();
            assert!(got.planes == frame.planes, "{name} at {time}");
            reader.seek(time + 0.001).unwrap();
            let (first, _) = reader.next_frame().unwrap().unwrap();
            assert!(first <= *time, "{name}: {first} after {time}");
        }
    }
}

#[test]
fn pictures_are_complete_where_only_parts_are_renewed() {
    let path = "tests/corpus/h264/zerolatency_refresh.mp4";
    let data = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
    let all = frames(&data, None);
    let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
    for (time, frame) in &all {
        let got = reader.frame_at(time + 0.001).unwrap().unwrap();
        assert!(got.planes == frame.planes, "at {time}");
    }
    // those from the second key picture on are right from the last of its time, which spares the first ones
    reader.seek(all.last().unwrap().0).unwrap();
    assert!(reader.next_frame().unwrap().unwrap().0 > all[0].0);
}

/// ffmpeg fills the time between pictures of AVI with empty packets when it copies from a container with finer times.
#[test]
fn empty_packets_do_not_disturb_the_order() {
    const EMPTY: usize = 90;
    let data = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/avi/open_gops.avi")).unwrap();
    let times = |empty: usize| {
        let mut demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
        let track = demuxer.info().tracks[0].clone();
        let mut display = DisplayTimes::new(&track, ContainerFormat::Avi).unwrap();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            let nothing = Packet {
                data: Vec::new().into(),
                ..packet.clone()
            };
            display.push(packet);
            (0..empty).for_each(|_| display.push(nothing.clone()));
        }
        let packets = std::iter::from_fn(|| display.pop(true)).filter(|packet| !packet.data.is_empty());
        packets.map(|packet| packet.pts.unwrap()).collect::<Vec<_>>()
    };
    let expected = times(0);
    assert!(!expected.is_sorted());
    assert_eq!(times(EMPTY), expected);
}

#[test]
fn bidirectional_pictures_have_times_before_the_one_they_need() {
    let path = "tests/corpus/bare/bidirectional.m1v";
    let data = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join(path)).unwrap();
    let demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
    let track = demuxer.info().tracks[0].clone();
    let format = ContainerFormat::detect(&data).unwrap();
    let mut packets = VideoPackets::new(demuxer, &track, format, &Cancel::default());
    let numbers: Vec<_> = std::iter::from_fn(|| packets.next_packet().unwrap())
        .map(|packet| (track.time_base.seconds(packet.pts.unwrap()) * 25.0).round() as i64)
        .collect();
    assert_eq!(numbers, [0, 3, 1, 2, 6, 4, 5, 9, 7, 8, 12, 10, 11, 13]);
}

/// AVI only numbers its packets, but programs that decode them on their own get the right times too.
#[test]
fn packets_have_times_of_display() {
    let data = fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/avi/open_gops.avi")).unwrap();
    let demuxer = containers::open(&data, Limits::default(), &Cancel::default()).unwrap();
    let track = demuxer.info().tracks[0].clone();
    let mut packets = VideoPackets::new(demuxer, &track, ContainerFormat::Avi, &Cancel::default());
    let mut decoder = codecs::open(&track, Limits::default(), &Cancel::default()).unwrap();
    let mut times = Vec::new();
    loop {
        let packet = packets.next_packet().unwrap();
        match &packet {
            Some(packet) => decoder.send(packet).unwrap(),
            None => decoder.flush().unwrap(),
        }
        while let Some(frame) = decoder.receive() {
            times.push(track.time_base.seconds(frame.pts.unwrap()));
        }
        if packet.is_none() {
            break;
        }
    }
    let expected: Vec<_> = frames(&data, None).into_iter().map(|(time, _)| time).collect();
    assert!(times.is_sorted());
    assert_eq!(times, expected);
}

/// The container gives a key picture the time of the bidirectional one that is shown before it, or packs both together.
#[cfg(feature = "mpeg4")]
#[test]
fn pictures_before_a_key_picture_are_found_by_their_time() {
    for name in ["packed.avi", "xvid_b.mkv", "simple.avi", "quarter_samples.mkv"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/corpus/mpeg4")
            .join(name);
        let data = fs::read(path).unwrap();
        let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
        for (time, frame) in frames(&data, None) {
            let got = reader.frame_at(time + 0.001).unwrap().unwrap();
            assert_eq!(got.pts, frame.pts, "{name} at {time}");
            assert!(got.planes == frame.planes, "{name} at {time}");
        }
    }
}

/// The same files: a key picture taken alone has the time that it has among all others.
#[cfg(feature = "mpeg4")]
#[test]
fn key_pictures_know_their_time() {
    for name in ["packed.avi", "xvid_b.mkv", "simple.avi", "quarter_samples.mkv"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/corpus/mpeg4")
            .join(name);
        let data = fs::read(path).unwrap();
        let expected = frames(&data, None);
        let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
        let mut count = 0;
        while let Some((time, frame)) = reader.next_key_frame(0.0).unwrap() {
            let (_, same) = expected
                .iter()
                .find(|(other, _)| other.total_cmp(&time).is_eq())
                .unwrap();
            assert!(frame.planes == same.planes, "{name} at {time}");
            count += 1;
        }
        assert!(count > 1, "{name}");
    }
}
