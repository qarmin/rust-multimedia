//! Tags written into every sample and read again; the sound has to stay as it is.

use std::{fs, io::Cursor, path::Path};

use aldio::{
    Control, ErrorKind, ProblemKind, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    hash,
    tags::{self, Picture, TagEdit, TagFormat, TagKey, TagOptions, Tags},
};

use crate::samples::{LOSSLESS, LOSSY, Sample, samples};

const TITLE: &str = "Za\u{17c}\u{f3}\u{142}\u{107}";

fn read(data: &[u8], what: &str) -> Tags {
    let options = TagOptions {
        pictures: true,
        ..TagOptions::default()
    };
    let tags = tags::read(data, &options).unwrap_or_else(|error| panic!("{what}: {error}"));
    assert!(tags.problems.is_empty(), "{what}: {:?}", tags.problems);
    tags
}

fn write(data: &[u8], edit: &TagEdit, what: &str) -> (Vec<u8>, bool) {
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
        if !is_writable(&sample) || what == "flac_fragments.mp4" {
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
        let has_pictures = ![".caf", ".webm"].iter().any(|ending| what.ends_with(ending));
        assert_eq!(found.pictures().next(), has_pictures.then_some(&picture()), "{what}");

        let edit = TagEdit::default()
            .set(TagKey::Title, "short")
            .remove(TagKey::TrackTotal);
        let (changed, is_in_place) = write(&tagged, &edit, what);
        let has_ending = found.list.iter().any(|tag| tag.format == TagFormat::Ape);
        assert!(
            is_in_place || has_ending || [".oga", ".spx"].iter().any(|ending| what.ends_with(ending)),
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
