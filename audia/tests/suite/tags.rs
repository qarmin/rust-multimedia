//! Tags written into every sample and read again; the sound has to stay as it is.

use std::{fs, io::Cursor, path::Path, time::Duration};

use audia::{
    Control, ErrorKind, ProblemKind, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    cut::{CutOptions, cut},
    decode, hash,
    repair::{Outcome, RepairOptions, repair},
    tags::{self, Picture, TagEdit, TagFormat, TagKey, TagOptions, Tags},
};

use crate::samples::{LOSSLESS, LOSSY, Sample, samples};

pub(crate) const TITLE: &str = "Za\u{17c}\u{f3}\u{142}\u{107}";

pub(crate) fn read(data: &[u8], what: &str) -> Tags {
    let options = TagOptions {
        pictures: true,
        ..TagOptions::default()
    };
    let tags = tags::read(data, &options).unwrap_or_else(|error| panic!("{what}: {error}"));
    assert!(tags.problems.is_empty(), "{what}: {:?}", tags.problems);
    tags
}

pub(crate) fn write(data: &[u8], edit: &TagEdit, what: &str) -> (Vec<u8>, bool) {
    let control = Control::default();
    let plan = tags::plan(data, edit, &control).unwrap_or_else(|error| panic!("{what}: {error}"));
    let mut out = Cursor::new(Vec::new());
    plan.write(data, &mut out, &control).unwrap();
    let out = out.into_inner();
    let report = |data: &[u8]| check(data, &CheckOptions::default()).unwrap();
    let (old, new) = (report(data), report(&out));
    assert_eq!(old.verdict, new.verdict, "{what}: {:?}", new.problems);
    assert_eq!(old.problems.count(), new.problems.count(), "{what}: {:?}", new.problems);
    let sound = |data: &[u8]| {
        let hashed = hash::coded(data, &ReaderOptions::default()).unwrap();
        (hashed.hash, hashed.bytes)
    };
    assert_eq!(sound(data), sound(&out), "{what}: the sound changed");
    (out, plan.is_in_place())
}

fn picture() -> Picture {
    let mut data = b"\x89PNG\r\n\x1a\n".to_vec();
    data.extend((0..3000_u32).map(|index| (index * 7 % 256) as u8));
    Picture::front(data)
}

/// Every tag but the shortest one can hold these.
fn full() -> TagEdit {
    let mut edit = TagEdit::default()
        .set(TagKey::Title, TITLE)
        .set_all(TagKey::Artist, vec!["One".to_owned(), "Two".to_owned()])
        .set(TagKey::Date, "2024-05-06")
        .set(TagKey::TrackNumber, "3")
        .set(TagKey::TrackTotal, "12")
        .set(TagKey::Genre, "Jazz")
        .set(TagKey::Comment, "a comment")
        .set(TagKey::Lyrics, "line\n".repeat(2000))
        .set(TagKey::Bpm, "120")
        .set(TagKey::Custom("Mood".to_owned()), "calm");
    edit.pictures = Some(vec![picture()]);
    edit
}

fn is_writable(sample: &Sample) -> bool {
    match tags::plan(&*sample.data, &TagEdit::default(), &Control::default()) {
        Ok(_) => true,
        Err(error) => {
            let kind = error.kind();
            assert!(
                matches!(kind, ErrorKind::Unsupported | ErrorKind::Damaged),
                "{}: {error}",
                sample.name
            );
            false
        }
    }
}

#[test]
fn fields_come_back_and_the_sound_stays() {
    let mut count = 0;
    let directories = LOSSLESS.iter().chain(&LOSSY).chain(&["unsupported"]);
    for sample in directories.flat_map(|directory| samples(directory)) {
        let what = &sample.name;
        // The list INFO has no names for half of these fields, and AVI and Wave64 have nothing else.
        if [".avi", ".w64"].iter().any(|ending| what.ends_with(ending)) || !is_writable(&sample) {
            continue;
        }
        count += 1;
        let (tagged, _) = write(&sample.data, &full(), what);
        let found = read(&tagged, what);
        for (key, value) in [
            (TagKey::Title, TITLE),
            (TagKey::Date, "2024-05-06"),
            (TagKey::TrackNumber, "3"),
            (TagKey::TrackTotal, "12"),
            (TagKey::Genre, "Jazz"),
            (TagKey::Comment, "a comment"),
            (TagKey::Bpm, "120"),
            (TagKey::Custom("MOOD".to_owned()), "calm"),
        ] {
            assert_eq!(found.get(&key), Some(value), "{what}: {key}");
        }
        assert_eq!(found.get(&TagKey::Lyrics).unwrap().len(), 10_000, "{what}");
        let artists: Vec<_> = found.all(&TagKey::Artist).collect();
        assert!(
            artists == ["One", "Two"] || artists == ["One/Two"] || artists == ["One,Two"],
            "{what}: {artists:?}"
        );
        let has_pictures = ![".caf", ".webm", ".flv"].iter().any(|ending| what.ends_with(ending));
        assert_eq!(found.pictures().next(), has_pictures.then_some(&picture()), "{what}");

        let edit = TagEdit::default()
            .set(TagKey::Title, "short")
            .remove(TagKey::TrackTotal);
        let (changed, is_in_place) = write(&tagged, &edit, what);
        let has_ending = found.list.iter().any(|tag| tag.format == TagFormat::Ape);
        assert!(
            is_in_place || has_ending || [".oga", ".spx", ".flv"].iter().any(|ending| what.ends_with(ending)),
            "{what} was moved"
        );
        let changed_tags = read(&changed, what);
        assert_eq!(changed_tags.get(&TagKey::Title), Some("short"), "{what}");
        assert_eq!(changed_tags.get(&TagKey::TrackNumber), Some("3"), "{what}");
        assert_eq!(changed_tags.get(&TagKey::TrackTotal), None, "{what}");
        assert_eq!(changed_tags.get(&TagKey::Genre), Some("Jazz"), "{what}");

        let clear = TagEdit {
            is_clear: true,
            ..TagEdit::default()
        };
        let (cleared, _) = write(&changed, &clear, what);
        let left = read(&cleared, what);
        assert!(
            left.list
                .iter()
                .all(|tag| tag.fields.is_empty() && tag.pictures.is_empty()),
            "{what}: {left:?}"
        );
    }
    assert!(count > 40, "only {count} samples");
}

#[test]
fn a_file_is_changed_in_place_or_replaced() {
    let sample = samples("mpeg")
        .into_iter()
        .find(|sample| sample.name == "l3_128k_joint.mp3")
        .unwrap();
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tmp/test_out");
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join(format!("tags_{}.mp3", std::process::id()));
    fs::write(&path, &sample.data).unwrap();
    for title in ["first", "second"] {
        let edit = TagEdit::default().set(TagKey::Title, title);
        tags::write_file(&path, &edit, &Control::default()).unwrap();
        let data = fs::read(&path).unwrap();
        assert_eq!(read(&data, title).get(&TagKey::Title), Some(title));
        assert!(data.len() > sample.data.len());
    }
    fs::remove_file(&path).unwrap();
}

/// Both ways of writing give the same bytes, also when tags at the end of the file get longer and shorter.
#[test]
fn a_changed_file_is_what_the_plan_writes() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tmp/test_out");
    fs::create_dir_all(&directory).unwrap();
    let path = directory.join(format!("end_{}.bin", std::process::id()));
    let clear = TagEdit {
        is_clear: true,
        ..TagEdit::default()
    };
    let short = TagEdit::default().set(TagKey::Title, "short").remove(TagKey::Lyrics);
    for directory in ["matroska", "wavpack", "ape", "aiff", "wav", "m4a", "vorbis"] {
        let sample = samples(directory).into_iter().find(is_writable).unwrap();
        fs::write(&path, &sample.data).unwrap();
        let mut data = sample.data;
        for edit in [&full(), &short, &clear, &short] {
            (data, _) = write(&data, edit, &sample.name);
            tags::write_file(&path, edit, &Control::default()).unwrap();
            assert!(fs::read(&path).unwrap() == data, "{}: {edit:?}", sample.name);
        }
    }
    fs::remove_file(&path).unwrap();
}

/// A tag of an old version in front of a sample.
fn with_tag(version: u8, flags: u8, body: &[u8]) -> Vec<u8> {
    let size = body.len();
    let mut data = vec![
        b'I',
        b'D',
        b'3',
        version,
        0,
        flags,
        0,
        0,
        (size >> 7) as u8,
        (size & 0x7f) as u8,
    ];
    data.extend_from_slice(body);
    let sample = samples("mpeg")
        .into_iter()
        .find(|sample| sample.name == "l3_128k_joint.mp3")
        .unwrap();
    let sound = tags::plan(
        &*sample.data,
        &TagEdit {
            is_clear: true,
            ..TagEdit::default()
        },
        &Control::default(),
    )
    .unwrap();
    let mut out = Cursor::new(Vec::new());
    sound.write(&*sample.data, &mut out, &Control::default()).unwrap();
    data.extend(out.into_inner());
    data
}

#[test]
fn old_versions_of_id3_stay_what_they_are() {
    let old = with_tag(
        2,
        0,
        b"TT2\0\0\x04\0abcTYE\0\0\x05\x001999ZZZ\0\0\x02xyTCO\0\0\x05\0(17)\0\0\0\0",
    );
    let three = with_tag(
        3,
        0x80,
        b"TIT2\0\0\0\x07\0\0\x01\xff\0\xfea\0b\0TYER\0\0\0\x05\0\0\x001999TDAT\0\0\0\x05\0\0\x000612\0\0",
    );
    for (data, version, title, date) in [(old, 2, "abc", "1999"), (three, 3, "ab", "1999-12-06")] {
        let what = format!("version {version}");
        let found = read(&data, &what);
        assert_eq!(found.get(&TagKey::Title), Some(title), "{what}");
        assert_eq!(found.get(&TagKey::Date), Some(date), "{what}");
        let (new, _) = write(&data, &full(), &what);
        assert_eq!(new[3], version, "{what}");
        let found = read(&new, &what);
        assert_eq!(found.get(&TagKey::Title), Some(TITLE), "{what}");
        assert_eq!(found.get(&TagKey::Date), Some("2024-05-06"), "{what}");
        assert_eq!(found.get(&TagKey::Genre), Some("Jazz"), "{what}");
        assert_eq!(found.pictures().next(), Some(&picture()), "{what}");
        if version == 2 {
            assert!(
                new.windows(8).any(|bytes| bytes == b"ZZZ\0\0\x02xy"),
                "an unknown frame is lost"
            );
        }
    }
}

/// Programs write wrong sizes, and what they are is not always damage.
#[test]
fn a_wrong_size_of_id3_does_not_hide_the_sound() {
    const SIZE: std::ops::Range<usize> = 6..10;
    let long_text = [&b"TIT2\0\0\x0f\xa1\0\0\0"[..], &[b'x'; 4000]].concat();
    let long_text_in_seven_bits = [&b"TIT2\0\0\x1f\x21\0\0\0"[..], &[b'x'; 4000]].concat();
    let sound = with_tag(3, 0, b"")[10..].to_vec();
    let expected = decode::<f32>(sound.as_slice(), &ReaderOptions::default())
        .unwrap()
        .samples;
    for (version, body) in [(3, &long_text), (4, &long_text), (4, &long_text_in_seven_bits)] {
        for padding in [0, 300] {
            let whole = with_tag(version, 0, &[&body[..], &vec![0; padding]].concat());
            let bytes = whole.len() - sound.len() - 10;
            let plain = (bytes as u32).to_be_bytes();
            for size in [plain, [0; 4], [0, 0, 1, 0], [0, 0, 0x50, 0], [0x7f; 4], [0, 0xff, 0, 0]] {
                let what = format!("version {version}, padding {padding}, size {size:?}");
                let mut file = whole.clone();
                file[SIZE].copy_from_slice(&size);
                let title = "x".repeat(4000);
                let tags = tags::read(file.as_slice(), &TagOptions::default()).unwrap();
                assert_eq!(tags.get(&TagKey::Title), Some(&*title), "{what}");
                let report = check(file.as_slice(), &CheckOptions::default()).unwrap();
                assert_eq!(report.verdict, Verdict::Intact, "{what}: {:?}", report.problems);
                let kinds: Vec<_> = report.problems.listed().iter().map(|problem| problem.kind).collect();
                assert_eq!(kinds, [ProblemKind::Tag], "{what}: {:?}", report.problems);
                let found = decode::<f32>(file.as_slice(), &ReaderOptions::default()).unwrap();
                assert!(found.samples == expected, "{what}");
                let edit = TagEdit::default().set(TagKey::Artist, "a");
                let mut new = Cursor::new(Vec::new());
                let plan = tags::plan(file.as_slice(), &edit, &Control::default()).unwrap();
                plan.write(file.as_slice(), &mut new, &Control::default()).unwrap();
                let new = new.into_inner();
                let report = check(new.as_slice(), &CheckOptions::default()).unwrap();
                assert_eq!(report.problems.count(), 0, "{what}: {:?}", report.problems);
                assert!(new.ends_with(&sound), "{what}");
            }
        }
    }
}

#[test]
fn a_repair_corrects_the_size_of_the_tag() {
    let mut file = with_tag(3, 0, b"TIT2\0\0\0\x03\0\0\0ab");
    let whole = file.clone();
    file[8] = 0x7f;
    let middle = file.len() - 1500;
    file[middle..middle + 900].fill(0);
    let mut new = Cursor::new(Vec::new());
    let report = repair(file.as_slice(), &mut new, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    assert_eq!(new.get_ref()[..40], whole[..40]);
}

/// Makes the length of a field too large, which stands `before` bytes in front of its name.
#[test]
fn check_tells_damaged_tags_from_damaged_sound() {
    let cases: [(&str, &str, &[u8], isize); 4] = [
        ("mpeg", "l3_128k_joint.mp3", b"TIT2", 5),
        ("flac", "s16_stereo.flac", b"TITLE=", -3),
        ("mp4", "aac_stereo.m4a", b"\xa9nam", -3),
        ("wav", "s16_stereo.wav", b"TIT2", 5),
    ];
    for (directory, name, field, distance) in cases {
        let found = samples(directory).into_iter().find(|sample| sample.name == name);
        let sample = found.unwrap_or_else(|| panic!("no sample {name}"));
        let (mut data, _) = write(&sample.data, &full(), name);
        let place = data.windows(field.len()).position(|bytes| bytes == field);
        let place = place.unwrap_or_else(|| panic!("no field in {name}"));
        data[place.checked_add_signed(distance).unwrap()] = 0x7f;
        let report = check(data.as_slice(), &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{name}: {:?}", report.problems);
        let kinds: Vec<_> = report.problems.listed().iter().map(|problem| problem.kind).collect();
        assert_eq!(kinds, [ProblemKind::Tag], "{name}: {:?}", report.problems);
    }
}

#[test]
fn a_missing_byte_of_padding_is_added() {
    let whole = samples("wav_frames")
        .into_iter()
        .find(|sample| sample.name == "mp2.wav")
        .unwrap()
        .data;
    // A chunk of one byte whose padding is missing.
    let odd = [&whole[..], b"abcd\x01\0\0\0a"].concat();
    for data in [&whole, &odd] {
        let edit = TagEdit::default().set(TagKey::Title, "title");
        let plan = tags::plan(&data[..], &edit, &Control::default()).unwrap();
        let mut out = Cursor::new(Vec::new());
        plan.write(&data[..], &mut out, &Control::default()).unwrap();
        let out = out.into_inner();
        let found = tags::read(&out[..], &TagOptions::default()).unwrap();
        assert_eq!(found.get(&TagKey::Title), Some("title"));
        assert_eq!(out.len() % 2, 0);
    }
}

/// The muxers of GStreamer put them there when a song is all there is.
#[test]
fn tags_of_the_only_track_of_mp4_are_those_of_the_file() {
    const HEADER: usize = 8;
    let place = |data: &[u8], kind: &[u8; 4]| data.windows(4).position(|bytes| bytes == kind).unwrap() - 4;
    let size = |data: &[u8], at: usize| u32::from_be_bytes(*data[at..].first_chunk().unwrap()) as usize;
    let clear = TagEdit {
        is_clear: true,
        ..TagEdit::default()
    };
    let sample = samples("mp4")
        .into_iter()
        .find(|sample| sample.name == "aac_stereo.m4a");
    let whole = sample.unwrap().data;
    let (mut data, _) = write(&whole, &clear.clone().set(TagKey::Title, "in the track"), "m4a");
    let track = place(&data, b"trak");
    let user_data = place(&data, b"udta");
    let track_end = track + size(&data, track);
    let len = size(&data, user_data);
    assert!(track < user_data && len > HEADER);
    data[track_end..user_data + len].rotate_right(len);
    let longer = ((track_end - track + len) as u32).to_be_bytes();
    data[track..track + 4].copy_from_slice(&longer);

    let title = |data: &[u8]| {
        let found = tags::read(data, &TagOptions::default()).unwrap();
        found.get(&TagKey::Title).map(str::to_owned)
    };
    assert_eq!(title(&data).as_deref(), Some("in the track"));
    let (changed, _) = write(&data, &TagEdit::default().set(TagKey::Title, "new"), "m4a");
    assert_eq!(title(&changed).as_deref(), Some("new"));
    assert!(!changed.windows(12).any(|bytes| bytes == b"in the track"));
    let (removed, _) = write(&changed, &clear, "m4a");
    assert_eq!(title(&removed), None);
}

/// `3gppmux` of GStreamer and phones write the first ones, cameras and old programs of Apple the others.
#[test]
fn tags_of_mp4_without_the_list_of_itunes() {
    const LANGUAGE: &[u8] = &[0x55, 0xc4];
    let item = |kind: &[u8; 4], body: &[u8]| {
        let size = (body.len() + 8) as u32;
        [&size.to_be_bytes()[..], kind, body].concat()
    };
    let mobile = |kind: &[u8; 4], text: &[u8]| item(kind, &[&[0; 4], LANGUAGE, text, &[0]].concat());
    let camera = |kind: &[u8; 4], text: &str| {
        let len = (text.len() as u16).to_be_bytes();
        item(kind, &[&len[..], LANGUAGE, text.as_bytes()].concat())
    };
    let wide: Vec<_> = "\u{feff}Ł".encode_utf16().flat_map(u16::to_be_bytes).collect();
    let all_mobile = [
        mobile(b"titl", "Zażółć".as_bytes()),
        mobile(b"perf", &[&wide[..], &[0]].concat()),
        item(b"yrrc", &[0, 0, 0, 0, 0x07, 0xd1]),
        item(b"loci", &[7; 9]),
    ];
    let all_camera = [
        camera(b"\xa9nam", "Zażółć"),
        camera(b"\xa9ART", "Ł"),
        camera(b"\xa9day", "2001"),
        item(b"loci", &[7; 9]),
    ];
    let sample = samples("mp4")
        .into_iter()
        .find(|sample| sample.name == "aac_stereo.m4a");
    let whole = sample.unwrap().data;
    let place = |data: &[u8], kind: &[u8; 4]| data.windows(4).rposition(|bytes| bytes == kind).unwrap() - 4;
    let size = |data: &[u8], at: usize| u32::from_be_bytes(*data[at..].first_chunk().unwrap()) as usize;
    for items in [all_mobile, all_camera] {
        let mut data = whole.clone();
        let old = place(&data, b"udta");
        let old_len = size(&data, old);
        let new = item(b"udta", &items.concat());
        let movie = place(&data, b"moov");
        let len = (size(&data, movie) + new.len() - old_len) as u32;
        data[movie..movie + 4].copy_from_slice(&len.to_be_bytes());
        data.splice(old..old + old_len, new);
        let found = tags::read(&data[..], &TagOptions::default()).unwrap();
        assert_eq!(found.get(&TagKey::Title), Some("Zażółć"));
        assert_eq!(found.get(&TagKey::Artist), Some("Ł"));
        assert_eq!(found.get(&TagKey::Date), Some("2001"));

        let (changed, _) = write(&data, &TagEdit::default().set(TagKey::Title, "new"), "m4a");
        let found = tags::read(&changed[..], &TagOptions::default()).unwrap();
        assert_eq!(found.get(&TagKey::Title), Some("new"));
        assert_eq!(found.get(&TagKey::Artist), Some("Ł"));
        assert!(!changed.windows(8).any(|bytes| bytes == "Zażó".as_bytes()));
        assert!(changed.windows(9).any(|bytes| bytes == [7; 9]));
    }
}

/// The clusters stay where they are, so the tables of places in the file stay right.
#[test]
fn tags_of_matroska_go_to_the_end_and_are_found_again() {
    let sample = samples("matroska")
        .into_iter()
        .find(|sample| sample.name == "flac.mka")
        .unwrap();
    let cluster = |data: &[u8]| data.windows(4).position(|id| id == [0x1f, 0x43, 0xb6, 0x75]).unwrap();
    let (tagged, is_in_place) = write(&sample.data, &full(), "flac.mka");
    assert!(!is_in_place);
    assert_eq!(cluster(&tagged), cluster(&sample.data));
    // The entry of the table leads to the tags from the start of the segment.
    let id = [0x12, 0x54, 0xc3, 0x67];
    let segment = tagged.windows(4).position(|id| id == [0x18, 0x53, 0x80, 0x67]).unwrap() + 12;
    let entry = tagged
        .windows(7)
        .position(|entry| entry[..3] == [0x53, 0xab, 0x84] && entry[3..] == id)
        .unwrap();
    let field = &tagged[entry + 7..];
    assert_eq!(field[..2], [0x53, 0xac]);
    let len = usize::from(field[2] & 0x7f);
    let place = field[3..3 + len]
        .iter()
        .fold(0, |place, &byte| place << 8 | usize::from(byte));
    assert_eq!(tagged[segment + place..][..4], id);
    // A part of the file that is missing takes the tags at its end along, and longer ones have no place.
    let cut = &sample.data[..sample.data.len() - 10];
    let error = tags::plan(cut, &full(), &Control::default()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Unsupported);
}

/// Without room behind the table at the start, what follows it moves into the place that the old tags leave.
#[test]
fn a_full_table_of_matroska_gets_longer() {
    let id = |id: u32| {
        id.to_be_bytes()
            .into_iter()
            .skip_while(|&byte| byte == 0)
            .collect::<Vec<_>>()
    };
    let element = |name: u32, body: &[u8]| {
        [
            id(name),
            (1 << 28 | body.len() as u32).to_be_bytes().to_vec(),
            body.to_vec(),
        ]
        .concat()
    };
    let sample = samples("matroska")
        .into_iter()
        .find(|sample| sample.name == "flac.mka")
        .unwrap();
    let find = |name: u32| {
        sample
            .data
            .windows(4)
            .enumerate()
            .filter(move |(_, four)| *four == name.to_be_bytes())
    };
    // The table names the description of the tracks too, so the last place counts.
    let tracks = find(0x1654_ae6b).next_back().unwrap().0;
    let clusters = find(0x1f43_b675).next().unwrap().0;
    let read_size = |at: usize| match sample.data[at] {
        first @ 0x80.. => (usize::from(first & 0x7f), 1),
        first @ 0x40.. => (usize::from(first & 0x3f) << 8 | usize::from(sample.data[at + 1]), 2),
        1 => (
            sample.data[at + 1..at + 8]
                .iter()
                .fold(0, |size, &byte| size << 8 | usize::from(byte)),
            8,
        ),
        other => panic!("a size that begins with {other}"),
    };
    let (len, width) = read_size(tracks + 4);
    let tracks = &sample.data[tracks..tracks + 4 + width + len];
    let (len, width) = read_size(clusters + 4);
    let cluster = &sample.data[clusters..clusters + 4 + width + len];
    // Far enough that the place of new tags needs one byte more than that of the old ones.
    let simple = element(
        0x67c8,
        &[element(0x45a3, b"GENRE"), element(0x4487, &[b'x'; 200])].concat(),
    );
    let tags = element(0x1254_c367, &element(0x7373, &simple));
    let seek = |name: u32, place: u8| {
        element(
            0x4dbb,
            &[element(0x53ab, &id(name)), element(0x53ac, &[place])].concat(),
        )
    };
    let table_len = 8 + 2 * seek(0x1654_ae6b, 0).len();
    let table = element(
        0x114d_9b74,
        &[
            seek(0x1654_ae6b, table_len as u8),
            seek(0x1254_c367, (table_len + tracks.len()) as u8),
        ]
        .concat(),
    );
    assert_eq!(table.len(), table_len);
    let head = &sample.data[..find(0x1853_8067).next().unwrap().0];
    let body = [&table, tracks, &tags, cluster].concat();
    let data = [head.to_vec(), element(0x1853_8067, &body)].concat();
    let (tagged, _) = write(&data, &full(), "a full table");
    let found = read(&tagged, "a full table");
    assert_eq!(found.get(&TagKey::Genre), Some("Jazz"));
    let segment = head.len() + 8;
    for name in [0x1654_ae6b_u32, 0x1254_c367] {
        let entry = [&[0x53, 0xab][..], &(1_u32 << 28 | 4).to_be_bytes(), &name.to_be_bytes()].concat();
        let old = tagged.windows(entry.len()).any(|bytes| bytes == entry);
        let short = [&[0x53, 0xab, 0x84][..], &name.to_be_bytes()].concat();
        assert!(!old || name != 0x1254_c367, "the entry was not written anew");
        let at = tagged.windows(short.len()).position(|bytes| bytes == short).unwrap() + short.len();
        let len = usize::from(tagged[at + 2] & 0x7f);
        let place = tagged[at + 3..at + 3 + len]
            .iter()
            .fold(0, |place, &byte| place << 8 | usize::from(byte));
        assert_eq!(tagged[segment + place..][..4], name.to_be_bytes());
    }
}

#[test]
fn compressed_frames_of_id3_are_read() {
    // Written by zlib: `\0a compressed title`.
    const PACKED: &[u8] =
        b"\x78\x9c\x63\x48\x54\x48\xce\xcf\x2d\x28\x4a\x2d\x2e\x4e\x4d\x51\x28\xc9\x2c\xc9\x49\x05\x00\x40\xb9\x06\xf9";
    let size = PACKED.len() as u8;
    // With the length in front, and in version 2.3 a group as well.
    let three = [
        &b"TIT2\0\0\0"[..],
        &[size + 5],
        b"\0\xa0\0\0\0\x13\x01",
        PACKED,
        b"TPE1\0\0\0\x03\0\0\0me",
    ]
    .concat();
    let four = [
        &b"TIT2\0\0\0"[..],
        &[size + 4],
        b"\0\x09\0\0\0\x13",
        PACKED,
        b"TPE1\0\0\0\x03\0\0\0me",
    ]
    .concat();
    for (version, body) in [(3, three), (4, four)] {
        let what = format!("version {version}");
        let file = with_tag(version, 0, &body);
        let found = read(&file, &what);
        assert_eq!(found.get(&TagKey::Title), Some("a compressed title"), "{what}");
        assert_eq!(found.get(&TagKey::Artist), Some("me"), "{what}");
        let (new, _) = write(&file, &TagEdit::default().set(TagKey::Artist, "you"), &what);
        assert_eq!(
            read(&new, &what).get(&TagKey::Title),
            Some("a compressed title"),
            "{what}"
        );
        let (new, _) = write(&new, &TagEdit::default().set(TagKey::Title, "plain"), &what);
        let found = read(&new, &what);
        assert_eq!(found.all(&TagKey::Title).collect::<Vec<_>>(), ["plain"], "{what}");
    }
}

#[test]
fn lyrics_with_times_ratings_and_chapters_of_id3_are_shown_and_kept() {
    let body = [
        &b"SYLT\0\0\0\x0f\0\0\0eng\x02\x01\0abc\0\0\0\x03\xe8"[..],
        b"POPM\0\0\0\x08\0\0me\0\xc4\0\0\0\x05",
        b"CHAP\0\0\0\x23\0\0two\0\0\0\x03\xe8\0\0\x07\xd0\0\0\0\0\0\0\0\0TIT2\0\0\0\x05\0\0\0last",
        b"CHAP\0\0\0\x24\0\0one\0\0\0\0\0\0\0\x03\xe8\0\0\0\0\0\0\0\0TIT2\0\0\0\x06\0\0\0first",
    ]
    .concat();
    let file = with_tag(3, 0, &body);
    let synchronised = TagKey::Custom("SyncedLyrics".to_owned());
    // 500 frames of 1152 samples.
    let in_frames = with_tag(3, 0, b"SYLT\0\0\0\x0f\0\0\0eng\x01\x01\0abc\0\0\0\x01\xf4");
    let found = read(&in_frames, "in frames");
    let rate = audia::probe(&*in_frames, &Control::default()).unwrap().tracks[0].sample_rate;
    let hundredths = 500 * 1152 * 100 / rate;
    let expected = format!("[00:{:02}.{:02}]abc", hundredths / 100, hundredths % 100);
    assert_eq!(found.get(&synchronised), Some(&*expected));
    let look = |file: &[u8], what: &str| {
        let found = read(file, what);
        assert_eq!(found.get(&synchronised), Some("[00:01.00]abc"), "{what}");
        assert_eq!(found.get(&TagKey::Custom("RATING".to_owned())), Some("196"), "{what}");
        let titles: Vec<_> = found.chapters().iter().map(|chapter| &*chapter.title).collect();
        assert_eq!(titles, ["first", "last"], "{what}");
    };
    look(&file, "before");
    let (new, _) = write(&file, &TagEdit::default().set(TagKey::Title, "title"), "title");
    look(&new, "after");
    let (new, _) = write(&new, &TagEdit::default().remove(synchronised.clone()), "removed");
    assert_eq!(read(&new, "removed").get(&synchronised), None);
    let lyrics = "[00:01.00]one\n[00:02.50]two";
    let (new, _) = write(&new, &TagEdit::default().set(synchronised.clone(), lyrics), "written");
    assert!(new.windows(4).any(|name| name == b"SYLT"));
    assert_eq!(read(&new, "written").get(&synchronised), Some(lyrics));
}

#[test]
fn a_tag_of_id3v2_behind_the_sound_stays_there() {
    const HEADER_BYTES: usize = 10;
    let sound = with_tag(3, 0, b"")[HEADER_BYTES..].to_vec();
    let frame = b"TIT2\0\0\0\x04\0\0\x03abc";
    let fields = [4, 0, 0x10, 0, 0, 0, frame.len() as u8];
    let tag = [&b"ID3"[..], &fields, frame, b"3DI", &fields].concat();
    let file = [&sound[..], &tag].concat();
    let found = read(&file, "before");
    assert_eq!(found.get(&TagKey::Title), Some("abc"));
    let edit = TagEdit::default().set(TagKey::Title, TITLE).set(TagKey::Album, "album");
    let (new, _) = write(&file, &edit, "after");
    assert!(new.starts_with(&sound));
    let found = read(&new, "after");
    assert_eq!(found.list.len(), 1);
    assert_eq!(found.get(&TagKey::Title), Some(TITLE));
    assert_eq!(found.get(&TagKey::Album), Some("album"));
    let clear = TagEdit {
        is_clear: true,
        ..TagEdit::default()
    };
    assert_eq!(write(&new, &clear, "cleared").0, sound);
}

#[test]
fn texts_of_aiff_are_read_and_changed() {
    fn chunk(id: [u8; 4], body: &[u8]) -> Vec<u8> {
        let size = (body.len() as u32).to_be_bytes();
        let padding = &[0][..body.len() % 2];
        [&id[..], &size[..], body, padding].concat()
    }
    let found = samples("aiff")
        .into_iter()
        .find(|sample| sample.name == "s16_stereo.aiff");
    let sample = found.unwrap();
    let mut file = sample.data;
    for (id, text) in [(b"NAME", "a name"), (b"AUTH", "me"), (b"ANNO", "one"), (b"ANNO", "two")] {
        file.extend(chunk(*id, text.as_bytes()));
    }
    file.extend(chunk(*b"COMT", b"\0\x01\0\0\0\x01\0\0\0\x05three\0"));
    let size = (file.len() as u32 - 8).to_be_bytes();
    file[4..8].copy_from_slice(&size);
    let found = read(&file, "before");
    assert_eq!(found.get(&TagKey::Title), Some("a name"));
    assert_eq!(found.all(&TagKey::Comment).collect::<Vec<_>>(), ["one", "two", "three"]);

    let edit = TagEdit::default()
        .set(TagKey::Title, "a much longer name")
        .remove(TagKey::Comment)
        .set(TagKey::Copyright, "nobody");
    let (new, _) = write(&file, &edit, "changed");
    let found = read(&new, "changed");
    for tag in &found.list {
        let values: Vec<_> = tag.fields.iter().map(|field| (&field.key, &*field.value)).collect();
        let artist = (&TagKey::Artist, "me");
        let title = (&TagKey::Title, "a much longer name");
        let copyright = (&TagKey::Copyright, "nobody");
        assert!(values.contains(&title) && values.contains(&copyright), "{values:?}");
        assert_eq!(values.contains(&artist), tag.format == TagFormat::Aiff, "{values:?}");
    }
    assert_eq!(found.list.len(), 2);
}

#[test]
fn notes_of_recorders_are_read_and_stay_until_they_are_named() {
    const HEADER_BYTES: usize = 12;
    let found = samples("wav")
        .into_iter()
        .find(|sample| sample.name == "s16_stereo.wav");
    let sample = found.unwrap();
    let mut description = vec![0; 602];
    description[..6].copy_from_slice(b"A door");
    let xml = b"<BWFXML><SCENE>12</SCENE></BWFXML>";
    let mut chunks = Vec::new();
    for (id, body) in [(b"bext", &description[..]), (b"iXML", &xml[..])] {
        chunks.extend(id);
        chunks.extend((body.len() as u32).to_le_bytes());
        chunks.extend(body);
    }
    let mut data = sample.data;
    data.splice(HEADER_BYTES..HEADER_BYTES, chunks);
    let size = data.len() as u32 - 8;
    data[4..8].copy_from_slice(&size.to_le_bytes());

    let notes = |tags: &Tags| -> Vec<_> {
        let of_recorder = tags.list.iter().filter(|tag| tag.format == TagFormat::Broadcast);
        of_recorder
            .flat_map(|tag| &tag.fields)
            .map(|field| (field.name.clone(), field.value.clone()))
            .collect()
    };
    let expected = [("DESCRIPTION", "A door"), ("TIME_REFERENCE", "0"), ("SCENE", "12")]
        .map(|(name, value)| (name.to_owned(), value.to_owned()));
    assert_eq!(notes(&read(&data, "recording")), expected);
    let (tagged, _) = write(&data, &full(), "recording");
    let tags = read(&tagged, "recording with tags");
    assert_eq!(tags.get(&TagKey::Title), Some(TITLE));
    assert_eq!(notes(&tags), expected);

    let custom = |name: &str| TagKey::Custom(name.to_owned());
    let edit = TagEdit::default()
        .set(custom("DESCRIPTION"), "A window")
        .set(custom("ORIGINATOR"), "me")
        .set(custom("SCENE"), "13 & more")
        .set(custom("TAKE"), "2");
    let (changed, _) = write(&tagged, &edit, "recording with other notes");
    let expected = [
        ("DESCRIPTION", "A window"),
        ("ORIGINATOR", "me"),
        ("TIME_REFERENCE", "0"),
        ("SCENE", "13 & more"),
        ("TAKE", "2"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()));
    let tags = read(&changed, "recording with other notes");
    assert_eq!(notes(&tags), expected);
    assert_eq!(tags.get(&TagKey::Title), Some(TITLE));
}

/// Also behind sound without the padding that belongs there.
#[test]
fn wave64_has_a_summary_list_and_notes_of_recorders() {
    const SIZE_PLACE: std::ops::Range<usize> = 16..24;
    let found = samples("wav")
        .into_iter()
        .find(|sample| sample.name == "s24_wave64.w64");
    let data = found.unwrap().data;
    let custom = |name: &str| TagKey::Custom(name.to_owned());
    let size_of = |file: &[u8]| u64::from_le_bytes(file[SIZE_PLACE].try_into().unwrap());
    for cut in [0, 3] {
        let what = format!("Wave64 without {cut} bytes");
        let mut file = data[..data.len() - cut].to_vec();
        let sound_size = u64::from_le_bytes(file[120..128].try_into().unwrap()) - cut as u64;
        file[120..128].copy_from_slice(&sound_size.to_le_bytes());
        let file_size = file.len() as u64;
        file[SIZE_PLACE].copy_from_slice(&file_size.to_le_bytes());

        let edit = TagEdit {
            adds_recorder_notes: true,
            ..full().set(custom("ORIGINATOR"), "me")
        };
        let (tagged, _) = write(&file, &edit, &what);
        assert_eq!(size_of(&tagged), tagged.len() as u64, "{what}");
        assert_eq!(tagged.len() % 8, 0, "{what}");
        let tags = read(&tagged, &what);
        assert_eq!(tags.get(&TagKey::Title), Some(TITLE), "{what}");
        assert_eq!(tags.get(&TagKey::Genre), Some("Jazz"), "{what}");
        assert_eq!(tags.get(&custom("ORIGINATOR")), Some("me"), "{what}");

        let (again, _) = write(&tagged, &TagEdit::default().set(TagKey::Title, "other"), &what);
        let tags = read(&again, &what);
        assert_eq!(tags.get(&TagKey::Title), Some("other"), "{what}");
        assert_eq!(tags.get(&TagKey::Genre), Some("Jazz"), "{what}");
        assert_eq!(tags.get(&custom("ORIGINATOR")), Some("me"), "{what}");

        let cleared = TagEdit {
            is_clear: true,
            ..TagEdit::default()
        };
        let (cleared, _) = write(&again, &cleared, &what);
        assert_eq!(size_of(&cleared), cleared.len() as u64, "{what}");
        assert_eq!(read(&cleared, &what).get(&TagKey::Title), None, "{what}");
    }
}

#[test]
fn a_new_tag_follows_a_list_without_padding() {
    let found = samples("wav")
        .into_iter()
        .find(|sample| sample.name == "s16_stereo.wav");
    let mut data = found.unwrap().data;
    let list = b"INFOIART\x03\0\0\0abc";
    data.extend(b"LIST");
    data.extend((list.len() as u32).to_le_bytes());
    data.extend(list);
    let size = data.len() as u32 - 8;
    data[4..8].copy_from_slice(&size.to_le_bytes());
    let edit = TagEdit::default().set(TagKey::Title, TITLE);
    let (tagged, _) = write(&data, &edit, "list without padding");
    let formats: Vec<_> = read(&tagged, "list without padding")
        .list
        .iter()
        .map(|tag| tag.format)
        .collect();
    assert!(formats.contains(&TagFormat::Id3v2), "{formats:?}");
    assert_eq!(read(&tagged, "list without padding").get(&TagKey::Artist), Some("abc"));
}

fn set_riff_size(data: &mut [u8]) {
    let size = data.len() as u32 - 8;
    data[4..8].copy_from_slice(&size.to_le_bytes());
}

/// Room of a fixed size that ends in zeros and what stood in the memory of the program.
#[test]
fn a_list_with_unused_room_inside_is_whole() {
    let found = samples("wav")
        .into_iter()
        .find(|sample| sample.name == "s16_stereo.wav");
    let mut data = found.unwrap().data;
    let list = b"INFOISFT\x07\0\0\0ACTIONS\0\0\0\0\0\0\0\0\0\0\0\0\0\x81\0\0\0\0\0";
    data.extend(b"LIST");
    data.extend((list.len() as u32).to_le_bytes());
    data.extend(list);
    set_riff_size(&mut data);
    let tags = read(&data, "a list with room");
    assert!(tags.problems.is_empty(), "{:?}", tags.problems);
    assert_eq!(tags.get(&TagKey::Encoder), Some("ACTIONS"));
    let (changed, _) = write(&data, &TagEdit::default().set(TagKey::Title, TITLE), "a list with room");
    let tags = read(&changed, "a list with room");
    assert_eq!(tags.get(&TagKey::Encoder), Some("ACTIONS"));
    assert_eq!(tags.get(&TagKey::Title), Some(TITLE));
}

#[test]
fn bytes_behind_the_told_end_of_wav_do_not_keep_tags_out() {
    let found = samples("wav")
        .into_iter()
        .find(|sample| sample.name == "s16_stereo.wav");
    let mut data = found.unwrap().data;
    let rest = [0x5a; 300];
    data.extend(rest);
    let (changed, _) = write(&data, &TagEdit::default().set(TagKey::Title, TITLE), "foreign end");
    assert_eq!(read(&changed, "foreign end").get(&TagKey::Title), Some(TITLE));
    assert!(changed.ends_with(&rest));
    assert_eq!(size_of_riff(&changed), changed.len() - rest.len());
}

#[test]
fn notes_of_recorders_are_only_added_when_asked_for() {
    const FILES: [&str; 3] = ["s16_stereo.wav", "s16_big_endian.wav", "s16_rf64.wav"];
    let custom = |name: &str| TagKey::Custom(name.to_owned());
    let of_recorder = |data: &[u8]| -> Vec<_> {
        let tags = read(data, "new notes").list.into_iter();
        tags.filter(|tag| tag.format == TagFormat::Broadcast)
            .map(|tag| {
                tag.fields
                    .into_iter()
                    .map(|field| (field.name, field.value))
                    .collect::<Vec<_>>()
            })
            .collect()
    };
    let expected = |fields: &[(&str, &str)]| -> Vec<_> {
        let fields = fields.iter();
        fields
            .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
            .collect()
    };
    let named = TagEdit::default()
        .set(custom("ORIGINATOR"), "me")
        .set(custom("SCENE"), "13");
    let files = samples("wav").into_iter();
    for sample in files.filter(|sample| FILES.contains(&sample.name.as_str())) {
        let (plain, _) = write(&sample.data, &named, &sample.name);
        assert!(of_recorder(&plain).is_empty(), "{}", sample.name);
        let adding = |edit: TagEdit| TagEdit {
            adds_recorder_notes: true,
            ..edit
        };
        let (new, _) = write(&sample.data, &adding(named.clone()), &sample.name);
        let both = [
            expected(&[("ORIGINATOR", "me"), ("TIME_REFERENCE", "0")]),
            expected(&[("SCENE", "13")]),
        ];
        assert_eq!(of_recorder(&new), both, "{}", sample.name);
        let title = TagEdit::default().set(TagKey::Title, TITLE);
        let (titled, _) = write(&sample.data, &adding(title), &sample.name);
        assert!(of_recorder(&titled).is_empty(), "{}", sample.name);
    }
}

/// Names of the fields as Picard spells them in each kind of tag.
#[test]
fn free_fields_are_spelled_as_other_programs_do() {
    let wide = |name: &str| name.encode_utf16().flat_map(u16::to_le_bytes).collect::<Vec<_>>();
    let cases: [(&str, &str, Vec<Vec<u8>>); 5] = [
        (
            "mpeg",
            "l3_128k_joint.mp3",
            vec![b"MusicBrainz Album Id\0".to_vec(), b"TEXT".to_vec(), b"TIPL".to_vec()],
        ),
        (
            "flac",
            "s16_stereo.flac",
            vec![b"MUSICBRAINZ_ALBUMID=".to_vec(), b"LYRICIST=".to_vec()],
        ),
        (
            "mp4",
            "aac_stereo.m4a",
            vec![b"MusicBrainz Album Id".to_vec(), b"LYRICIST".to_vec()],
        ),
        (
            "wavpack",
            "stereo.wv",
            vec![b"MUSICBRAINZ_ALBUMID\0".to_vec(), b"Lyricist\0".to_vec()],
        ),
        (
            "unsupported",
            "speech.wma",
            vec![wide("MusicBrainz/Album Id"), wide("WM/Writer")],
        ),
    ];
    let fields = [
        ("musicbrainz album id", "b1a9c0e9-d987-4042-ae91-78d6a3267d69"),
        ("Lyricist", "poet"),
        ("Mixer", "somebody"),
        ("ORIGINALDATE", "1999-12-31"),
    ];
    let custom = |name: &str| TagKey::Custom(name.to_owned());
    for (directory, name, spelled) in cases {
        let found = samples(directory).into_iter().find(|sample| sample.name == name);
        let sample = found.unwrap_or_else(|| panic!("no sample {name}"));
        let edit = fields
            .iter()
            .fold(TagEdit::default(), |edit, (key, value)| edit.set(custom(key), *value));
        let (tagged, _) = write(&sample.data, &edit, name);
        for spelling in &spelled {
            let is_there = tagged.windows(spelling.len()).any(|bytes| bytes == spelling);
            assert!(is_there, "{name}: {}", String::from_utf8_lossy(spelling));
        }
        let tags = read(&tagged, name);
        for (key, value) in fields {
            assert_eq!(tags.get(&custom(key)), Some(value), "{name}: {key}");
        }
        let shown = tags.list.iter().flat_map(|tag| &tag.fields);
        let shown: Vec<_> = shown.map(|field| field.key.to_string()).collect();
        assert!(
            shown.iter().any(|key| key == "MUSICBRAINZ_ALBUMID"),
            "{name}: {shown:?}"
        );
        let edit = TagEdit::default().remove(custom("MIXER"));
        let (removed, _) = write(&tagged, &edit, name);
        assert_eq!(read(&removed, name).get(&custom("Mixer")), None, "{name}");
    }
}

/// The list as ffmpeg writes it, in front of the sound or behind everything.
#[test]
fn the_list_of_avi_is_read_and_changed_where_it_is() {
    let found = samples("avi").into_iter().find(|sample| sample.name == "pcm.avi");
    let whole = found.expect("no sample pcm.avi").data;
    assert!(read(&whole, "pcm.avi").list.is_empty());
    let list = b"LIST\x2a\0\0\0INFOIART\x05\0\0\0Some\0\0INAM\x06\0\0\0Title\0IPRT\x02\0\0\x003\0";
    let sound_place = whole.windows(4).position(|bytes| bytes == b"movi").unwrap() - 8;
    for place in [sound_place, whole.len()] {
        let mut file = whole.clone();
        file.splice(place..place, list.iter().copied());
        let size = (file.len() as u32 - 8).to_le_bytes();
        file[4..8].copy_from_slice(&size);
        let tags = read(&file, "pcm.avi");
        for (key, value) in [
            (TagKey::Artist, "Some"),
            (TagKey::Title, "Title"),
            (TagKey::TrackNumber, "3"),
        ] {
            assert_eq!(tags.get(&key), Some(value), "at {place}: {key}");
        }
        let sound = |data: &[u8]| hash::coded(data, &ReaderOptions::default()).unwrap().hash;
        assert_eq!(sound(&file), sound(&whole), "at {place}");
        let edit = TagEdit::default().set(TagKey::Title, "New").remove(TagKey::Artist);
        let (changed, is_in_place) = write(&file, &edit, "pcm.avi");
        assert!(is_in_place && changed.len() == file.len(), "at {place}");
        let tags = read(&changed, "pcm.avi");
        assert_eq!(tags.get(&TagKey::Title), Some("New"), "at {place}");
        assert_eq!(tags.get(&TagKey::Artist), None, "at {place}");
        assert_eq!(tags.get(&TagKey::TrackNumber), Some("3"), "at {place}");
        let part = CutOptions {
            start: Duration::from_millis(50),
            ..CutOptions::default()
        };
        let mut out = Cursor::new(Vec::new());
        cut(&*file, &mut out, &part).unwrap();
        let tags = read(out.get_ref(), "a part of pcm.avi");
        assert_eq!(tags.get(&TagKey::Title), Some("Title"), "at {place}");
        // Too little is left for a chunk of unused room.
        let (changed, _) = write(&file, &TagEdit::default().set(TagKey::Title, "Tit"), "pcm.avi");
        assert_eq!(changed.len(), file.len(), "at {place}");
        let tags = read(&changed, "pcm.avi");
        assert_eq!(tags.get(&TagKey::Title), Some("Tit"), "at {place}");
        // Behind the sound the list gets longer, in front of it the unused room of ffmpeg takes a longer one.
        for (length, is_there_room) in [(500, true), (5000, false)] {
            let title = "t".repeat(length);
            let edit = TagEdit::default().set(TagKey::Title, title.as_str());
            let (changed, is_in_place) = write(&file, &edit, "pcm.avi");
            assert_eq!(
                is_in_place,
                is_there_room && place == sound_place,
                "{length} at {place}"
            );
            let tags = read(&changed, "pcm.avi");
            assert_eq!(tags.get(&TagKey::Title), Some(title.as_str()), "{length} at {place}");
            assert_eq!(tags.get(&TagKey::Artist), Some("Some"), "{length} at {place}");
            assert_eq!(size_of_riff(&changed), changed.len(), "{length} at {place}");
            let (shorter, _) = write(&changed, &TagEdit::default().set(TagKey::Title, "New"), "pcm.avi");
            assert_eq!(shorter.len(), changed.len(), "{length} at {place}");
            assert_eq!(
                read(&shorter, "pcm.avi").get(&TagKey::Title),
                Some("New"),
                "{length} at {place}"
            );
        }
    }
}

#[test]
fn the_list_of_ffmpeg_in_avi_is_read() {
    let sample = samples("avi_tags").remove(0);
    let tags = read(&sample.data, &sample.name);
    let found = [TagKey::Title, TagKey::Artist, TagKey::TrackNumber].map(|key| tags.get(&key).map(str::to_owned));
    assert_eq!(found, ["a title", "somebody", "3"].map(|value| Some(value.to_owned())));
}

fn size_of_riff(file: &[u8]) -> usize {
    8 + u32::from_le_bytes(*file[4..].first_chunk().unwrap()) as usize
}

#[test]
fn avi_without_a_list_gets_one() {
    let mut count = 0;
    for sample in ["avi", "avi_lossy"].into_iter().flat_map(samples) {
        let what = &sample.name;
        let nothing = tags::plan(&*sample.data, &TagEdit::default(), &Control::default()).unwrap();
        assert!(nothing.is_empty(), "{what}");
        // The unused room in front of the sound has 1024 bytes.
        for (title, is_there_room) in [("Title".to_owned(), true), ("long ".repeat(300), false)] {
            count += 1;
            let edit = TagEdit::default()
                .set(TagKey::Title, title.as_str())
                .set(TagKey::Artist, "Some");
            let (tagged, is_in_place) = write(&sample.data, &edit, what);
            assert_eq!(is_in_place, is_there_room, "{what}");
            assert_eq!(size_of_riff(&tagged), tagged.len(), "{what}");
            let tags = read(&tagged, what);
            assert_eq!(tags.get(&TagKey::Title), Some(title.as_str()), "{what}");
            assert_eq!(tags.get(&TagKey::Artist), Some("Some"), "{what}");
            let clear = TagEdit {
                is_clear: true,
                ..TagEdit::default()
            };
            let (cleared, _) = write(&tagged, &clear, what);
            assert!(
                read(&cleared, what).list.iter().all(|tag| tag.fields.is_empty()),
                "{what}"
            );
        }
    }
    assert!(count >= 14);
}

/// `VirtualDub` fills the last sector behind the only part, and some programs count the header of the file or leave a rest.
#[test]
fn a_long_list_goes_to_the_end_of_the_part_of_avi() {
    let found = samples("avi").into_iter().find(|sample| sample.name == "pcm.avi");
    let whole = found.unwrap().data;
    let mut filled = whole.clone();
    filled.extend(b"JUNK\xf0\0\0\0");
    filled.resize(filled.len() + 0xf0, 0);
    let mut counted = whole.clone();
    counted[4..8].copy_from_slice(&(whole.len() as u32).to_le_bytes());
    let rest = [&whole[..], &[0; 2]].concat();
    let sound = |data: &[u8]| hash::coded(data, &ReaderOptions::default()).unwrap().hash;
    let title = "long ".repeat(300);
    let edit = TagEdit::default().set(TagKey::Title, title.as_str());
    for (data, what) in [
        (filled, "a filled sector"),
        (counted, "a counted header"),
        (rest, "a rest"),
    ] {
        let (changed, _) = write(&data, &edit, what);
        assert_eq!(read(&changed, what).get(&TagKey::Title), Some(title.as_str()), "{what}");
        assert_eq!(size_of_riff(&changed), changed.len(), "{what}");
        assert_eq!(sound(&changed), sound(&whole), "{what}");
    }
}

#[test]
fn movements_are_counted_like_tracks() {
    let cases: [(&str, &str, &[&[u8]]); 5] = [
        ("mpeg", "l3_128k_joint.mp3", &[b"MVIN"]),
        ("flac", "s16_stereo.flac", &[b"MOVEMENT=3", b"MOVEMENTTOTAL=4"]),
        ("mp4", "aac_stereo.m4a", &[b"\xa9mvi", b"\xa9mvc"]),
        ("wavpack", "stereo.wv", &[b"MOVEMENT\x003", b"MOVEMENTTOTAL\x004"]),
        ("unsupported", "speech.wma", &[]),
    ];
    for (directory, name, spelled) in cases {
        let found = samples(directory).into_iter().find(|sample| sample.name == name);
        let sample = found.unwrap_or_else(|| panic!("no sample {name}"));
        let edit = TagEdit::default()
            .set(TagKey::MovementNumber, "3")
            .set(TagKey::MovementTotal, "4");
        let (tagged, _) = write(&sample.data, &edit, name);
        for spelling in spelled {
            let is_there = tagged.windows(spelling.len()).any(|bytes| bytes == *spelling);
            assert!(is_there, "{name}: {}", String::from_utf8_lossy(spelling));
        }
        let numbers = |data: &[u8]| {
            let tags = read(data, name);
            let get = |key| tags.get(&key).map(str::to_owned);
            (get(TagKey::MovementNumber), get(TagKey::MovementTotal))
        };
        assert_eq!(numbers(&tagged), (Some("3".to_owned()), Some("4".to_owned())), "{name}");
        let (other, _) = write(&tagged, &TagEdit::default().set(TagKey::MovementNumber, "1"), name);
        assert_eq!(numbers(&other), (Some("1".to_owned()), Some("4".to_owned())), "{name}");
        let (alone, _) = write(&tagged, &TagEdit::default().remove(TagKey::MovementTotal), name);
        assert_eq!(numbers(&alone), (Some("3".to_owned()), None), "{name}");
    }
}
