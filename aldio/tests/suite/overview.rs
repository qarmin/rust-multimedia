//! What a list of songs shows, compared with counting every frame, and tags in the forms that other programs write.

use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use aldio::{
    Control, ErrorKind, Overview, Source, overview, probe,
    tags::{TagKey, TagOptions},
};

use crate::samples::{LOSSLESS, LOSSY, samples};

/// Above this a length may be estimated.
const COUNTED_BYTES: usize = 1 << 24;

fn overview_of(data: &[u8]) -> Overview {
    overview(data, &TagOptions::default()).unwrap()
}

fn sample(directory: &str, name: &str) -> Vec<u8> {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("{name} is missing")).data
}

#[test]
fn short_files_are_counted() {
    for sample in LOSSLESS.iter().chain(&LOSSY).flat_map(|directory| samples(directory)) {
        let what = &sample.name;
        let found = overview_of(&sample.data);
        assert_eq!(
            found.info.unwrap(),
            probe(&*sample.data, &Control::default()).unwrap(),
            "{what}"
        );
        assert!(!found.is_estimated, "{what}");
    }
}

/// Remembers which pieces are read.
struct Counted<'a> {
    data: &'a [u8],
    pieces: BTreeSet<u64>,
}

const PIECE_BYTES: u64 = 1 << 12;

impl Source for Counted<'_> {
    fn size(&self) -> u64 {
        self.data.len() as u64
    }

    fn read_at(&mut self, offset: u64, len: usize) -> aldio::Result<&[u8]> {
        let read = self.data.read_at(offset, len)?;
        self.pieces
            .extend(offset / PIECE_BYTES..(offset + read.len() as u64).div_ceil(PIECE_BYTES));
        Ok(read)
    }
}

const AC3_KILOBITS: u32 = 448;

/// Long files of different parts, none of which tells the length.
#[test]
fn the_length_of_long_files_is_estimated() {
    const MOST_READ: usize = COUNTED_BYTES / 4;
    for (directory, names) in [
        ("aac", &["64k_stereo.aac"][..]),
        ("ac3", &["stereo.ac3"]),
        ("mpeg", &["l3_vbr_stereo.mp3", "l3_128k_joint.mp3"]),
    ] {
        let parts: Vec<_> = names.iter().map(|name| sample(directory, name)).collect();
        let mut data = Vec::new();
        for part in &parts {
            let end = data.len() + 2 * COUNTED_BYTES / parts.len();
            while data.len() < end {
                data.extend_from_slice(part);
            }
        }
        let counted = probe(&*data, &Control::default()).unwrap();
        let counted = counted.tracks[0].duration().unwrap().as_secs_f64();
        let mut source = Counted {
            data: &data,
            pieces: BTreeSet::new(),
        };
        let found = overview(&mut source, &TagOptions::default()).unwrap();
        if directory == "ac3" {
            assert_eq!(found.kilobits(), Some(AC3_KILOBITS));
        }
        let estimated = found.duration().unwrap().as_secs_f64();
        assert!(found.is_estimated, "{names:?}");
        assert!(
            (estimated / counted - 1.0).abs() < 0.03,
            "{names:?}: {estimated} s instead of {counted} s"
        );
        let read = source.pieces.len() * PIECE_BYTES as usize;
        assert!(read < MOST_READ, "{names:?}: {read} bytes are read");
    }
}

/// The tags of a Flash Video again and again, with times that go on.
fn long_flv(part: &[u8], len: usize) -> Vec<u8> {
    const FILE_HEADER_BYTES: usize = 13;
    const HEADER_BYTES: usize = 11;
    const SIZE_BYTES: usize = 4;
    const SOUND: u8 = 8;
    let mut data = part[..FILE_HEADER_BYTES].to_vec();
    let mut start = 0;
    while data.len() < len {
        let (mut last, mut step) = (start, 0);
        let mut rest = &part[FILE_HEADER_BYTES..];
        while let [kind, s2, s1, s0, t2, t1, t0, t3, ..] = *rest {
            let bytes = u32::from_be_bytes([0, s2, s1, s0]) as usize;
            let (tag, behind) = rest.split_at(HEADER_BYTES + bytes + SIZE_BYTES);
            rest = behind;
            if kind == SOUND {
                let place = data.len();
                data.extend_from_slice(tag);
                let time = start + u32::from_be_bytes([t3, t2, t1, t0]);
                let [t3, t2, t1, t0] = time.to_be_bytes();
                data[place + 4..place + 8].copy_from_slice(&[t2, t1, t0, t3]);
                (last, step) = (time, time - last);
            }
        }
        start = last + step;
    }
    data
}

/// The packets of an MPEG-TS again and again, with counters and times that go on.
fn long_ts(part: &[u8], stride: usize, step_ticks: u64, len: usize) -> Vec<u8> {
    const PACKET_BYTES: usize = 188;
    const TIME_PLACE: usize = 9;
    let mut counters = BTreeMap::new();
    let mut data = Vec::new();
    let mut start = 0;
    while data.len() < len {
        for whole in part.chunks_exact(stride) {
            let place = data.len() + stride - PACKET_BYTES;
            data.extend_from_slice(whole);
            let packet = &mut data[place..];
            let counter = counters.entry([packet[1] & 0x1f, packet[2]]).or_insert(0_u8);
            packet[3] = packet[3] & 0xf0 | *counter & 0x0f;
            *counter = counter.wrapping_add(1);
            let has_adaptation = packet[3] & 0x20 != 0;
            let unit = if has_adaptation { 5 + usize::from(packet[4]) } else { 4 };
            let unit = &mut packet[unit..];
            if unit.starts_with(&[0, 0, 1]) && unit[7] & 0x80 != 0 {
                let [b0, b1, b2, b3, b4] = [0, 1, 2, 3, 4].map(|index| u64::from(unit[TIME_PLACE + index]));
                let time = (b0 >> 1 & 7) << 30 | b1 << 22 | (b2 >> 1) << 15 | b3 << 7 | b4 >> 1;
                let time = time + start;
                let marked = [
                    (time >> 29 & 0xe) as u8 | 0x21,
                    (time >> 22) as u8,
                    (time >> 14) as u8 | 1,
                ];
                unit[TIME_PLACE..TIME_PLACE + 3].copy_from_slice(&marked);
                unit[TIME_PLACE + 3..TIME_PLACE + 5].copy_from_slice(&[(time >> 7) as u8, (time << 1) as u8 | 1]);
            }
        }
        start += step_ticks;
    }
    data
}

/// The chunks of an AVI again and again, with a header that tells it.
fn long_avi(part: &[u8], len: usize) -> Vec<u8> {
    const HEADER_BYTES: usize = 8;
    const KIND_BYTES: usize = 4;
    const LENGTH: usize = 32;
    let number = |place: usize| u32::from_le_bytes(part[place..place + 4].try_into().unwrap());
    let find = |name: &[u8]| part.windows(name.len()).position(|bytes| bytes == name).unwrap();
    let movie = find(b"movi");
    let chunks = &part[movie + KIND_BYTES..movie + number(movie - KIND_BYTES) as usize];
    let times = len / chunks.len();
    let mut data = part[..movie + KIND_BYTES].to_vec();
    data.extend(chunks.repeat(times));
    let streams = part[..movie].windows(KIND_BYTES).enumerate();
    let lengths = streams.filter(|(_, bytes)| bytes == b"auds").map(|(place, _)| {
        let length = place + LENGTH;
        (length, number(length) as usize * times)
    });
    let sizes = [
        (KIND_BYTES, data.len() - HEADER_BYTES),
        (movie - KIND_BYTES, chunks.len() * times + KIND_BYTES),
    ];
    for (place, value) in sizes.into_iter().chain(lengths) {
        data[place..place + 4].copy_from_slice(&(value as u32).to_le_bytes());
    }
    data
}

#[test]
fn the_length_of_avi_comes_from_the_header_of_its_sound() {
    const MOST_READ: usize = COUNTED_BYTES / 2;
    for (directory, name) in [("avi", "pcm.avi"), ("avi_lossy", "mp3.avi"), ("avi_lossy", "ac3.avi")] {
        let data = long_avi(&sample(directory, name), 2 * COUNTED_BYTES);
        let counted = probe(&*data, &Control::default()).unwrap().tracks.remove(0);
        let mut source = Counted {
            data: &data,
            pieces: BTreeSet::new(),
        };
        let found = overview(&mut source, &TagOptions::default()).unwrap();
        assert!(found.is_estimated, "{name}");
        let (length, whole) = (found.duration().unwrap(), counted.duration().unwrap());
        let ratio = length.as_secs_f64() / whole.as_secs_f64();
        assert!((ratio - 1.0).abs() < 0.01, "{name}: {length:?} instead of {whole:?}");
        let (rate, whole) = (found.bit_rate().unwrap(), counted.bit_rate().unwrap());
        let ratio = rate as f64 / whole as f64;
        assert!(
            (ratio - 1.0).abs() < 0.1,
            "{name}: {rate} instead of {whole} bits per second"
        );
        let read = source.pieces.len() * PIECE_BYTES as usize;
        assert!(read < MOST_READ, "{name}: {read} bytes are read");
        // Without a length in the header all chunks are counted.
        let length = data.windows(4).position(|bytes| bytes == b"auds").unwrap() + 32;
        let mut untold = data;
        untold[length..length + 4].fill(0);
        assert!(!overview_of(&untold).is_estimated, "{name}");
    }
}

#[test]
fn all_streams_of_a_long_avi_are_listed() {
    let data = long_avi(&sample("labels", "two.avi"), 2 * COUNTED_BYTES);
    let counted = probe(&*data, &Control::default()).unwrap().tracks;
    let found = overview_of(&data);
    assert!(found.is_estimated);
    let tracks = found.info.unwrap().tracks;
    assert_eq!((tracks.len(), counted.len()), (2, 2));
    for (found, counted) in tracks.iter().zip(&counted) {
        assert_eq!((found.id, &found.codec), (counted.id, &counted.codec));
        let ratio = found.duration().unwrap().as_secs_f64() / counted.duration().unwrap().as_secs_f64();
        assert!((ratio - 1.0).abs() < 0.01, "{ratio}");
    }
}

/// The packets of a program stream of MPEG-2 again and again, with times that go on.
fn long_ps(part: &[u8], step_ticks: u64, len: usize) -> Vec<u8> {
    const PACK_BYTES: usize = 14;
    const PACKET_START_BYTES: usize = 6;
    const TIME_PLACE: usize = 9;
    let mut data = Vec::new();
    let mut start = 0;
    while data.len() < len {
        let mut rest = part;
        while let [0, 0, 1, code, high, low, ..] = *rest {
            let bytes = if code == 0xba {
                PACK_BYTES + usize::from(rest[PACK_BYTES - 1] & 7)
            } else {
                PACKET_START_BYTES + usize::from(u16::from_be_bytes([high, low]))
            };
            let (packet, behind) = rest.split_at(bytes);
            rest = behind;
            let place = data.len();
            data.extend_from_slice(packet);
            let packet = &mut data[place..];
            if matches!(code, 0xbd | 0xc0) && packet[7] & 0x80 != 0 {
                let old = [0, 1, 2, 3, 4].map(|index| u64::from(packet[TIME_PLACE + index]));
                let [b0, b1, b2, b3, b4] = old;
                let time = ((b0 >> 1 & 7) << 30 | b1 << 22 | (b2 >> 1) << 15 | b3 << 7 | b4 >> 1) + start;
                packet[TIME_PLACE..TIME_PLACE + 5].copy_from_slice(&[
                    (time >> 29 & 0xe) as u8 | b0 as u8 & 0xf0 | 1,
                    (time >> 22) as u8,
                    (time >> 14) as u8 | 1,
                    (time >> 7) as u8,
                    (time << 1) as u8 | 1,
                ]);
            }
        }
        start += step_ticks;
    }
    data
}

#[test]
fn the_length_of_program_streams_comes_from_their_times() {
    const MOST_READ: usize = COUNTED_BYTES / 2;
    const TICKS: u64 = 90_000;
    let mut count = 0;
    for sample in samples("mpegps") {
        let what = &sample.name;
        if !what.ends_with(".vob") {
            continue;
        }
        count += 1;
        let track = probe(&*sample.data, &Control::default()).unwrap().tracks.remove(0);
        let ticks = track.samples.unwrap() * TICKS / u64::from(track.sample_rate);
        let data = long_ps(&sample.data, ticks, 2 * COUNTED_BYTES);
        let counted = probe(&*data, &Control::default()).unwrap().tracks.remove(0);
        let mut source = Counted {
            data: &data,
            pieces: BTreeSet::new(),
        };
        let found = overview(&mut source, &TagOptions::default()).unwrap();
        assert!(found.is_estimated, "{what}");
        let (length, whole) = (found.duration().unwrap(), counted.duration().unwrap());
        let ratio = length.as_secs_f64() / whole.as_secs_f64();
        assert!((ratio - 1.0).abs() < 0.01, "{what}: {length:?} instead of {whole:?}");
        let read = source.pieces.len() * PIECE_BYTES as usize;
        assert!(read < MOST_READ, "{what}: {read} bytes are read");
        // Scenes whose times begin anew hide between the places.
        let scenes = long_ps(&sample.data, 0, 2 * COUNTED_BYTES);
        assert!(!overview_of(&scenes).is_estimated, "{what}");
    }
    assert!(count > 0);
}

#[test]
fn the_length_of_flash_and_transport_streams_comes_from_their_times() {
    const MOST_READ: usize = COUNTED_BYTES / 2;
    const TICKS: u64 = 90_000;
    let stream = |name: &str, stride: usize| {
        let part = sample("mpegts", name);
        let track = probe(&*part, &Control::default()).unwrap().tracks.remove(0);
        let ticks = track.samples.unwrap() * TICKS / u64::from(track.sample_rate);
        long_ts(&part, stride, ticks, 2 * COUNTED_BYTES)
    };
    for (what, data) in [
        ("aac.flv", long_flv(&sample("flv_lossy", "aac.flv"), 2 * COUNTED_BYTES)),
        ("mp3.flv", long_flv(&sample("flv_lossy", "mp3.flv"), 2 * COUNTED_BYTES)),
        ("aac.ts", stream("aac.ts", 188)),
        ("aac.ts without tables", stream("aac.ts", 188).split_off(3 * 188)),
        ("mp3.ts", stream("mp3.ts", 188)),
        ("ac3.m2ts", stream("ac3.m2ts", 192)),
    ] {
        let counted = probe(&*data, &Control::default()).unwrap().tracks.remove(0);
        let mut source = Counted {
            data: &data,
            pieces: BTreeSet::new(),
        };
        let found = overview(&mut source, &TagOptions::default()).unwrap();
        assert!(found.is_estimated, "{what}");
        let ratio = |found: f64, counted: f64| (found / counted - 1.0).abs();
        let (length, whole) = (found.duration().unwrap(), counted.duration().unwrap());
        assert!(
            ratio(length.as_secs_f64(), whole.as_secs_f64()) < 0.01,
            "{what}: {length:?} instead of {whole:?}"
        );
        let (rate, whole) = (found.bit_rate().unwrap(), counted.bit_rate().unwrap());
        assert!(
            ratio(rate as f64, whole as f64) < 0.1,
            "{what}: {rate} instead of {whole} bits per second"
        );
        let read = source.pieces.len() * PIECE_BYTES as usize;
        assert!(read < MOST_READ, "{what}: {read} bytes are read");
        // Two files one behind the other.
        let half = &data[..data.len() / 1504 / 2 * 1504];
        if what == "aac.ts" {
            let joined = overview_of(&[half, half].concat());
            assert!(!joined.is_estimated, "{what}");
        }
    }
}

#[test]
fn all_streams_of_long_films_are_listed() {
    const MOST_READ: usize = COUNTED_BYTES / 2;
    const TICKS: f64 = 90_000.0;
    /// The longer one of both streams.
    const TS_STEP: u64 = 46_080;
    const PS_STEP: u64 = 28_800;
    let (ts, ps) = (sample("labels", "two.ts"), sample("labels", "two.vob"));
    for (what, data, times) in [
        (
            "two.ts",
            long_ts(&ts, 188, TS_STEP, 2 * COUNTED_BYTES),
            (2 * COUNTED_BYTES).div_ceil(ts.len()) as f64 * TS_STEP as f64,
        ),
        (
            "two.vob",
            long_ps(&ps, PS_STEP, 2 * COUNTED_BYTES),
            (2 * COUNTED_BYTES).div_ceil(ps.len()) as f64 * PS_STEP as f64,
        ),
    ] {
        let mut source = Counted {
            data: &data,
            pieces: BTreeSet::new(),
        };
        let found = overview(&mut source, &TagOptions::default()).unwrap();
        assert!(found.is_estimated, "{what}");
        let tracks = found.info.unwrap().tracks;
        assert_eq!(tracks.len(), 2, "{what}");
        for (track, id) in tracks.iter().zip(0..) {
            assert_eq!(track.id, id, "{what}");
            assert!(track.bit_rate().is_some_and(|rate| rate > 0), "{what}");
            let seconds = track.duration().unwrap().as_secs_f64();
            let ratio = seconds / (times / TICKS);
            assert!(
                (ratio - 1.0).abs() < 0.02,
                "{what}: {ratio} of the length for track {id}"
            );
        }
        let read = source.pieces.len() * PIECE_BYTES as usize;
        assert!(read < MOST_READ, "{what}: {read} bytes are read");
    }
}

/// Each block would cost a jump of the disk.
#[test]
fn blocks_of_wavpack_are_not_visited() {
    const MOST_READ: usize = 1 << 19;
    let part = sample("wavpack", "stereo.wv");
    let data = part.repeat((1 << 21) / part.len());
    let mut source = Counted {
        data: &data,
        pieces: BTreeSet::new(),
    };
    let found = overview(&mut source, &TagOptions::default()).unwrap();
    assert_eq!(found.duration(), overview_of(&part).duration());
    assert!(!found.is_estimated);
    let read = source.pieces.len() * PIECE_BYTES as usize;
    assert!(read < MOST_READ, "{read} bytes are read");
}

/// A frame of ID3v2.3 with a text in Latin-1.
fn frame(id: [u8; 4], text: &str) -> Vec<u8> {
    let mut data = id.to_vec();
    data.extend((text.len() as u32 + 1).to_be_bytes());
    data.extend([0, 0, 0]);
    data.extend(text.bytes());
    data
}

fn with_frames(frames: &[Vec<u8>], sound: &[u8]) -> Vec<u8> {
    let body = frames.concat();
    let mut data = b"ID3\x03\0\0\0\0".to_vec();
    data.extend([(body.len() >> 7) as u8, (body.len() & 0x7f) as u8]);
    data.extend(body);
    data.extend_from_slice(sound);
    data
}

fn with_id3v1(sound: &[u8], title: &str, year: &str, genre: u8) -> Vec<u8> {
    let mut tag = [0; 128];
    tag[..3].copy_from_slice(b"TAG");
    tag[3..3 + title.len()].copy_from_slice(title.as_bytes());
    tag[93..97].copy_from_slice(year.as_bytes());
    tag[127] = genre;
    [sound, &tag].concat()
}

#[test]
fn an_empty_field_gives_way_to_the_next_tag() {
    let sound = sample("mpeg", "l3_mpeg_2.mp3");
    let old = with_id3v1(&sound, "Short title", "1999", 17);
    let frames = [
        frame(*b"TIT2", " "),
        frame(*b"TPE1", "One/Two"),
        frame(*b"TYER", "about 2001"),
    ];
    let tags = overview_of(&with_frames(&frames, &old)).tags;
    assert_eq!(tags.get(&TagKey::Title), Some("Short title"));
    assert_eq!(tags.get(&TagKey::Artist), Some("One/Two"));
    assert_eq!(tags.get(&TagKey::Genre), Some("Rock"));
    assert_eq!(tags.year(), Some("2001"));
    assert_eq!(overview_of(&old).tags.year(), Some("1999"));
}

#[test]
fn the_year_is_found_in_every_form_of_a_date() {
    let sound = sample("mpeg", "l3_mpeg_2.mp3");
    for (date, year) in [
        ("1999-05-03", Some("1999")),
        ("19990503", Some("1999")),
        ("3 May 1999", Some("1999")),
        ("03.05.1999 12:00", Some("1999")),
        ("99", None),
        ("", None),
    ] {
        let file = with_frames(&[frame(*b"TYER", date)], &sound);
        assert_eq!(overview_of(&file).tags.year(), year, "{date}");
    }
}

/// A cover must not make the bit rate higher.
#[test]
fn pictures_do_not_count_as_sound() {
    let sound = sample("mpeg", "l3_mpeg_2.mp3");
    let cover = frame(*b"APIC", &format!("image/png\0\x03\0{}", "x".repeat(10_000)));
    let with_cover = overview_of(&with_frames(&[cover], &sound));
    assert_eq!(with_cover.bit_rate(), overview_of(&sound).bit_rate());
    assert!(with_cover.bit_rate().unwrap() > 0);
}

#[test]
fn damage_of_one_part_leaves_the_other() {
    let file = with_frames(&[frame(*b"TIT2", "A title")], &sample("flac", "s16_stereo.flac")[..20]);
    let found = overview_of(&file);
    assert_eq!(found.tags.get(&TagKey::Title), Some("A title"));
    assert_eq!((found.duration(), found.bit_rate()), (None, None));
    let error = found.info.unwrap_err();
    assert!(error.is_damage(), "{error}");

    let unknown = overview(&b"no sound at all"[..], &TagOptions::default());
    assert_eq!(unknown.unwrap_err().kind(), ErrorKind::UnknownFormat);
}

#[test]
fn a_length_that_matroska_tells_gives_a_bit_rate() {
    for sample in samples("webm").into_iter().chain(samples("matroska")) {
        let found = overview_of(&sample.data);
        let sound = found.track().unwrap().coded_bytes;
        assert!(
            sound.is_some_and(|bytes| bytes > 0 && bytes < sample.data.len() as u64),
            "{}: {sound:?}",
            sample.name
        );
        assert_eq!(
            found.bit_rate().is_some(),
            found.duration().is_some_and(|duration| duration > Duration::ZERO),
            "{}",
            sample.name
        );
    }
}

#[cfg(feature = "serde")]
#[test]
fn results_can_be_stored() {
    fn again<T: serde::Serialize + serde::de::DeserializeOwned>(value: &T) -> T {
        serde_json::from_str(&serde_json::to_string(value).unwrap()).unwrap()
    }

    for sample in ["labels", "matroska", "mp4", "flac"].into_iter().flat_map(samples) {
        let what = &sample.name;
        let found = overview_of(&sample.data);
        let read = again(&found);
        assert_eq!(read.info.unwrap(), found.info.unwrap(), "{what}");
        assert_eq!(read.tags, found.tags, "{what}");
        let damaged = &sample.data[..sample.data.len() / 2];
        let report = aldio::check::check(damaged, &aldio::check::CheckOptions::default()).unwrap();
        assert_eq!(again(&report), report, "{what}");
    }
    let unread = Overview {
        info: Err(aldio::Error::unsupported("a format of tomorrow")),
        is_estimated: false,
        tags: aldio::tags::Tags::default(),
    };
    assert_eq!(again(&unread).info.unwrap_err().kind(), ErrorKind::Unsupported);
}
