//! Chapters wherever a container keeps them.

use std::io::Cursor;

use aldio::{
    Control,
    tags::{self, Chapter, TagEdit, TagKey, Tags},
};

use crate::{
    samples::samples,
    tags::{TITLE, read, write},
};

fn chapter_titles(found: &Tags) -> Vec<(u128, &str)> {
    let chapters = found.chapters().iter();
    chapters
        .map(|chapter| (chapter.start.as_millis(), &*chapter.title))
        .collect()
}

#[test]
fn chapters_among_comments_are_read() {
    let custom = |name: &str| TagKey::Custom(name.to_owned());
    let edit = TagEdit::default()
        .set(custom("CHAPTER002"), "00:00:01.250")
        .set(custom("CHAPTER002NAME"), "second")
        .set(custom("CHAPTER001"), "00:00:00.000")
        .set(custom("CHAPTER001NAME"), "first");
    for directory in ["flac", "vorbis"] {
        let sample = samples(directory).into_iter().next().unwrap();
        let (new, _) = write(&sample.data, &edit, &sample.name);
        let found = read(&new, &sample.name);
        assert_eq!(
            chapter_titles(&found),
            [(0, "first"), (1250, "second")],
            "{}",
            sample.name
        );
    }
}

/// A cue sheet is only asked when nothing else tells chapters.
#[test]
fn songs_of_a_cue_sheet_are_chapters() {
    const SHEET: &str = "FILE \"a.wav\" WAVE\nTRACK 01 AUDIO\nTITLE \"one\"\nINDEX 01 00:00:00\nTRACK 02 AUDIO\nTITLE \"two\"\nINDEX 01 00:01:15";
    let custom = |name: &str| TagKey::Custom(name.to_owned());
    for directory in ["flac", "wavpack"] {
        let sample = samples(directory).into_iter().next().unwrap();
        let edit = TagEdit::default().set(custom("Cuesheet"), SHEET);
        let (new, _) = write(&sample.data, &edit, &sample.name);
        let found = read(&new, &sample.name);
        assert_eq!(chapter_titles(&found), [(0, "one"), (1200, "two")], "{}", sample.name);
    }
}

/// APE tags have no other place for them. What the old sheet tells about the album and its songs stays.
#[test]
fn chapters_become_a_cue_sheet_in_ape_tags() {
    let chapter = |seconds, title: &str| Chapter {
        start: std::time::Duration::from_secs(seconds),
        end: None,
        title: title.to_owned(),
    };
    let with = |chapters: &[Chapter]| TagEdit {
        chapters: Some(chapters.to_vec()),
        ..TagEdit::default()
    };
    let sheet = TagKey::Custom("Cuesheet".to_owned());
    for directory in ["wavpack", "ape"] {
        let sample = samples(directory).into_iter().next().unwrap();
        let what = &sample.name;
        let edit = with(&[chapter(1, "second"), chapter(0, "first")]);
        let (new, _) = write(&sample.data, &edit, what);
        let found = read(&new, what);
        assert_eq!(chapter_titles(&found), [(0, "first"), (1000, "second")], "{what}");
        assert!(found.get(&sheet).unwrap().starts_with("FILE "), "{what}");

        let old = "PERFORMER \"Band\"\nFILE \"a.wav\" WAVE\nTRACK 01 AUDIO\nISRC PLA001234567\nINDEX 01 00:00:00";
        let (new, _) = write(&new, &TagEdit::default().set(sheet.clone(), old), what);
        let (new, _) = write(&new, &edit, what);
        let found = read(&new, what);
        assert_eq!(chapter_titles(&found), [(0, "first"), (1000, "second")], "{what}");
        let text = found.get(&sheet).unwrap();
        assert!(
            text.starts_with("PERFORMER \"Band\"") && text.contains("ISRC PLA001234567"),
            "{what}: {text}"
        );

        let (new, _) = write(&new, &with(&[]), what);
        assert!(read(&new, what).get(&sheet).is_none(), "{what}");
    }
}

/// Beside the usual comments, which tell the times exactly.
#[test]
fn a_cue_sheet_among_comments_follows_new_chapters() {
    const OLD: &str =
        "PERFORMER \"Band\"\nFILE \"a.wav\" WAVE\nTRACK 01 AUDIO\nISRC PLA001234567\nTITLE \"old\"\nINDEX 01 00:00:00";
    /// Its songs lie in other files.
    const FOREIGN: &str = "FILE \"a.wav\" WAVE\nTRACK 01 AUDIO\nINDEX 01 00:00:00\nFILE \"b.wav\" WAVE\nTRACK 02 AUDIO\nINDEX 01 00:00:00";
    let chapter = |milliseconds, title: &str| Chapter {
        start: std::time::Duration::from_millis(milliseconds),
        end: None,
        title: title.to_owned(),
    };
    let with = |chapters: &[Chapter]| TagEdit {
        chapters: Some(chapters.to_vec()),
        ..TagEdit::default()
    };
    let sheet = TagKey::Custom("CUESHEET".to_owned());
    // The second one has ID3v2 as well.
    for (directory, name) in [
        ("flac", "s16_stereo.flac"),
        ("flac", "s16_between_tags.flac"),
        ("vorbis", "q5_stereo.ogg"),
        ("mpeg", "l3_vbr_stereo.mp3"),
    ] {
        let sample = samples(directory)
            .into_iter()
            .find(|sample| sample.name == name)
            .unwrap();
        let what = &sample.name;
        let (old, _) = write(&sample.data, &TagEdit::default().set(sheet.clone(), OLD), what);
        let (new, _) = write(&old, &with(&[chapter(0, "first"), chapter(1001, "second")]), what);
        let found = read(&new, what);
        assert_eq!(chapter_titles(&found), [(0, "first"), (1001, "second")], "{what}");
        let text = found.get(&sheet).unwrap();
        for known in [
            "PERFORMER \"Band\"",
            "ISRC PLA001234567",
            "TITLE \"first\"",
            "TITLE \"second\"",
            "INDEX 01 00:01:00",
        ] {
            assert!(text.contains(known), "{what}: {known} in {text}");
        }
        assert!(!text.contains("old"), "{what}: {text}");

        let (none, _) = write(&new, &with(&[]), what);
        let found = read(&none, what);
        assert!(found.get(&sheet).is_none() && found.chapters().is_empty(), "{what}");

        let (foreign, _) = write(&sample.data, &TagEdit::default().set(sheet.clone(), FOREIGN), what);
        let (new, _) = write(&foreign, &with(&[chapter(0, "first")]), what);
        assert_eq!(read(&new, what).get(&sheet), Some(FOREIGN), "{what}");
    }
}

/// The block of FLAC has no titles, and comments win over it.
#[test]
fn the_cue_sheet_of_flac_goes_with_the_last_chapter() {
    const STREAM_INFO_END: usize = 4 + 4 + 34;
    const CUE_SHEET: u8 = 5;
    const IS_LAST: u8 = 0x80;
    const HEADER_BYTES: usize = 128 + 8 + 259;
    let track = |place: u64, number: u8, indexes: &[u8]| {
        let mut track = [&place.to_be_bytes()[..], &[number], &[0; 26], &[indexes.len() as u8]].concat();
        for &index in indexes {
            track.extend([&[0; 8][..], &[index, 0, 0, 0]].concat());
        }
        track
    };
    let sheet = [&[0; HEADER_BYTES][..], &[2], &track(0, 1, &[1]), &track(4410, 170, &[])].concat();
    let sample = samples("flac")
        .into_iter()
        .find(|sample| sample.name == "s16_stereo.flac");
    let sample = sample.unwrap();
    let (tagged, _) = write(
        &sample.data,
        &TagEdit::default().set(TagKey::Title, TITLE),
        &sample.name,
    );
    let size = (sheet.len() as u32).to_be_bytes();
    let (front, behind) = tagged.split_at(STREAM_INFO_END);
    let file = [front, &[CUE_SHEET], &size[1..], &sheet, behind].concat();
    assert_eq!(chapter_titles(&read(&file, "with a sheet")), [(0, "")]);
    // The only other block of the sample holds comments.
    let comments = u32::from_be_bytes(sample.data[STREAM_INFO_END..][..4].try_into().unwrap());
    let frames = STREAM_INFO_END + 4 + (comments & 0xff_ffff) as usize;
    let without_comments = [
        front,
        &[IS_LAST | CUE_SHEET],
        &size[1..],
        &sheet,
        &sample.data[frames..],
    ]
    .concat();
    assert_eq!(chapter_titles(&read(&without_comments, "only a sheet")), [(0, "")]);

    let edit = TagEdit {
        chapters: Some(Vec::new()),
        ..TagEdit::default()
    };
    let (new, _) = write(&file, &edit, "without a sheet");
    let found = read(&new, "without a sheet");
    assert!(found.chapters().is_empty());
    assert_eq!(found.get(&TagKey::Title), Some(TITLE));
}

/// The order does not matter, other fields stay, and new chapters take the place of the old ones.
#[test]
fn written_chapters_come_back() {
    let chapter = |milliseconds, title: &str| Chapter {
        start: std::time::Duration::from_millis(milliseconds),
        end: None,
        title: title.to_owned(),
    };
    let with = |chapters: &[Chapter]| TagEdit {
        chapters: Some(chapters.to_vec()),
        ..TagEdit::default()
    };
    let mut count = 0;
    for directory in ["flac", "vorbis", "mpeg", "m4a", "matroska", "webm"] {
        for sample in samples(directory) {
            let what = &sample.name;
            let can_hold = [".flac", ".ogg", ".mp3", ".m4a", ".mka", ".webm"];
            // Tags of a stream without its start are not written.
            let has_no_start = what == "s16_piece_of_stream.flac";
            if has_no_start || !can_hold.iter().any(|ending| what.ends_with(ending)) {
                continue;
            }
            let edit = TagEdit {
                chapters: Some(vec![chapter(1250, "\u{17b}\u{f3}\u{142}w"), chapter(0, "first")]),
                ..TagEdit::default().set(TagKey::Title, TITLE)
            };
            let (new, _) = write(&sample.data, &edit, what);
            let found = read(&new, what);
            assert_eq!(
                chapter_titles(&found),
                [(0, "first"), (1250, "\u{17b}\u{f3}\u{142}w")],
                "{what}"
            );
            assert_eq!(found.get(&TagKey::Title), Some(TITLE), "{what}");
            let (new, _) = write(&new, &with(&[chapter(500, "only")]), what);
            assert_eq!(chapter_titles(&read(&new, what)), [(500, "only")], "{what}");
            let (new, _) = write(&new, &with(&[]), what);
            let found = read(&new, what);
            assert!(found.chapters().is_empty(), "{what}");
            assert_eq!(found.get(&TagKey::Title), Some(TITLE), "{what}");
            count += 1;
        }
    }
    assert!(count > 5, "{count}");
}

/// The box `chpl` lies in `udta` beside the list of iTunes and stays there when that changes.
#[test]
fn chapters_of_mp4_are_read_and_kept() {
    fn atom(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32 + 8).to_be_bytes()[..], &kind, body].concat()
    }
    let chapters = b"\x01\0\0\0\0\0\0\0\x02\0\0\0\0\0\0\0\0\x05First\0\0\0\0\0\x2d\xc6\xc0\x06Second";
    let movie = atom(*b"moov", &atom(*b"udta", &atom(*b"chpl", chapters)));
    let file = [atom(*b"ftyp", b"M4A \0\0\0\0"), movie].concat();
    let expected = [(0, "First"), (300, "Second")];
    assert_eq!(chapter_titles(&read(&file, "before")), expected);
    let edit = TagEdit::default().set(TagKey::Title, TITLE);
    let plan = tags::plan(&*file, &edit, &Control::default()).unwrap();
    let mut out = Cursor::new(Vec::new());
    plan.write(&*file, &mut out, &Control::default()).unwrap();
    let found = out.into_inner();
    let found = read(&found, "after");
    assert_eq!(chapter_titles(&found), expected);
    assert_eq!(found.get(&TagKey::Title), Some(TITLE));
}

fn element(id: &[u8], body: &[u8]) -> Vec<u8> {
    [id, &[0x40, body.len() as u8], body].concat()
}

/// Some programs write the tags of a song for its track, next to how it was coded.
#[test]
fn tags_for_the_only_track_of_matroska_are_those_of_the_file() {
    let simple = |name: &str, text: &str| {
        let fields = [
            element(&[0x45, 0xa3], name.as_bytes()),
            element(&[0x44, 0x87], text.as_bytes()),
        ];
        element(&[0x67, 0xc8], &fields.concat())
    };
    let list = |track: &[u8], tags: &[Vec<u8>]| {
        let targets = element(&[0x63, 0xc0], track);
        element(&[0x73, 0x73], &[targets, tags.concat()].concat())
    };
    let track = |id: u8| element(&[0xae], &element(&[0x73, 0xc5], &[id]));
    let file = |tracks: &[u8]| {
        let of_track = [
            simple("TITLE", TITLE),
            simple("ARTIST", "hidden"),
            simple("BPS", "1000"),
        ];
        let tags = [
            list(&element(&[0x63, 0xc5], &[7]), &of_track),
            list(&[], &[simple("ARTIST", "shown")]),
        ];
        let segment = [
            element(&[0x16, 0x54, 0xae, 0x6b], tracks),
            element(&[0x12, 0x54, 0xc3, 0x67], &tags.concat()),
        ];
        let header = element(&[0x1a, 0x45, 0xdf, 0xa3], &element(&[0x42, 0x82], b"matroska"));
        [header, element(&[0x18, 0x53, 0x80, 0x67], &segment.concat())].concat()
    };
    let one = file(&track(7));
    let found = read(&one, "one track");
    assert_eq!(found.get(&TagKey::Title), Some(TITLE));
    assert_eq!(found.all(&TagKey::Artist).collect::<Vec<_>>(), ["shown"]);
    assert_eq!(found.get(&TagKey::Custom("BPS".to_owned())), None);
    for tracks in [track(8), [track(7), track(8)].concat()] {
        assert_eq!(read(&file(&tracks), "another track").get(&TagKey::Title), None);
    }

    let edit = TagEdit::default().remove(TagKey::Title).remove(TagKey::Artist);
    let plan = tags::plan(&*one, &edit, &Control::default()).unwrap();
    let mut out = Cursor::new(Vec::new());
    plan.write(&*one, &mut out, &Control::default()).unwrap();
    let new = out.into_inner();
    let found = read(&new, "removed");
    assert_eq!((found.get(&TagKey::Title), found.get(&TagKey::Artist)), (None, None));
    assert!(new.windows(3).any(|bytes| bytes == b"BPS"));
}

#[test]
fn chapters_of_matroska_are_read() {
    let chapter = |start: u32, title: &str, others: &[u8]| {
        let start = element(&[0x91], &start.to_be_bytes());
        let display = element(&[0x80], &element(&[0x85], title.as_bytes()));
        element(&[0xb6], &[&start[..], &display, others].concat())
    };
    let edition = [
        chapter(300_000_000, "second", &[]),
        chapter(100, "hidden", &element(&[0x98], &[1])),
        chapter(0, "first", &element(&[0x92], &300_000_000_u32.to_be_bytes())),
        chapter(
            400_000_000,
            "hidden too",
            &[element(&[0x98], &[1]), chapter(500_000_000, "inner", &[])].concat(),
        ),
    ];
    let chapters = element(&[0x10, 0x43, 0xa7, 0x70], &element(&[0x45, 0xb9], &edition.concat()));
    let header = element(&[0x1a, 0x45, 0xdf, 0xa3], &element(&[0x42, 0x82], b"matroska"));
    let file = [header, element(&[0x18, 0x53, 0x80, 0x67], &chapters)].concat();
    let found = read(&file, "chapters");
    assert_eq!(chapter_titles(&found), [(0, "first"), (300, "second"), (500, "inner")]);
    let ends: Vec<_> = found.chapters().iter().map(|chapter| chapter.end).collect();
    assert_eq!(ends, [Some(std::time::Duration::from_millis(300)), None, None]);
}

/// Two chapters with a name and a time without one, in a track that the track of the sound names.
#[test]
fn chapters_in_a_track_of_text_are_read() {
    fn atom(kind: [u8; 4], body: &[u8]) -> Vec<u8> {
        [&(body.len() as u32 + 8).to_be_bytes()[..], &kind, body].concat()
    }
    fn numbers(kind: [u8; 4], numbers: &[u32]) -> Vec<u8> {
        let body: Vec<_> = numbers.iter().flat_map(|number| number.to_be_bytes()).collect();
        atom(kind, &body)
    }
    let texts = [&b"\0\x05First"[..], b"\0\0", b"\0\x06\xfe\xff\0H\0i"];
    let start = atom(*b"ftyp", b"M4A \0\0\0\0");
    let sound = atom(*b"mdat", &texts.concat());
    let offset = start.len() as u32 + 8;
    let sizes = texts.map(|text| text.len() as u32);
    let table = [
        numbers(*b"stts", &[0, 2, 1, 300, 2, 100]),
        numbers(*b"stsc", &[0, 1, 1, 3, 1]),
        numbers(*b"stsz", &[0, 0, 3, sizes[0], sizes[1], sizes[2]]),
        numbers(*b"stco", &[0, 1, offset]),
    ];
    let media = [
        numbers(*b"mdhd", &[0, 0, 0, 1000, 500, 0]),
        atom(*b"hdlr", b"\0\0\0\0mhlrtext\0\0\0\0\0\0\0\0\0\0\0\0\0"),
        atom(*b"minf", &atom(*b"stbl", &table.concat())),
    ];
    let text_track = [
        numbers(*b"tkhd", &[0, 0, 0, 2, 0, 500]),
        atom(*b"mdia", &media.concat()),
    ];
    let sound_track = [
        numbers(*b"tkhd", &[0, 0, 0, 1, 0, 500]),
        atom(*b"tref", &numbers(*b"chap", &[2])),
    ];
    let with = |tracks: &[Vec<u8>]| [&start[..], &sound, &atom(*b"moov", &tracks.concat())].concat();
    let text_track = atom(*b"trak", &text_track.concat());
    let file = with(&[atom(*b"trak", &sound_track.concat()), text_track.clone()]);
    let found = read(&file, "track of text");
    assert_eq!(chapter_titles(&found), [(0, "First"), (400, "Hi")]);
    assert_eq!(found.chapters()[0].end, Some(std::time::Duration::from_millis(300)));
    assert!(chapter_titles(&read(&with(&[text_track]), "not named")).is_empty());
    let edit = TagEdit {
        chapters: Some(Vec::new()),
        ..TagEdit::default()
    };
    let plan = tags::plan(&*file, &edit, &Control::default()).unwrap();
    let mut out = Cursor::new(Vec::new());
    plan.write(&*file, &mut out, &Control::default()).unwrap();
    assert!(chapter_titles(&read(&out.into_inner(), "removed")).is_empty());
}

/// Players of Apple do not look into the box `chpl`, so without it the same chapters have to be found.
#[test]
fn chapters_of_mp4_are_written_as_a_track_of_text() {
    const BOX_OF_NERO: &[u8] = b"chpl";
    let time = std::time::Duration::from_millis;
    let places = |file: &[u8], what: &[u8]| -> Vec<usize> {
        let windows = file.windows(what.len()).enumerate();
        windows
            .filter(|(_, bytes)| *bytes == what)
            .map(|(place, _)| place)
            .collect()
    };
    let chapter = |start, end: Option<u64>, title: &str| Chapter {
        start: time(start),
        end: end.map(time),
        title: title.to_owned(),
    };
    let mut count = 0;
    for sample in samples("m4a") {
        let what = &sample.name;
        if !what.ends_with(".m4a") || !places(&sample.data, b"moof").is_empty() {
            continue;
        }
        let mut file = sample.data.clone();
        // The second time the old track goes.
        for last in ["last", "\u{17b}\u{f3}\u{142}w"] {
            let edit = TagEdit {
                chapters: Some(vec![
                    chapter(200, None, last),
                    chapter(20, Some(100), "first"),
                    chapter(120, None, "second"),
                ]),
                ..TagEdit::default()
            };
            (file, _) = write(&file, &edit, what);
            let mut without_box = file.clone();
            for place in places(&file, BOX_OF_NERO) {
                without_box[place..place + BOX_OF_NERO.len()].copy_from_slice(b"skip");
            }
            let found = read(&without_box, what);
            assert_eq!(
                chapter_titles(&found),
                [(20, "first"), (120, "second"), (200, last)],
                "{what}"
            );
            let ends: Vec<_> = found.chapters().iter().map(|chapter| chapter.end).collect();
            assert_eq!(ends[..2], [Some(time(100)), Some(time(200))], "{what}");
            assert_eq!(places(&file, b"gmhd").len(), 1, "{what}");
        }
        // Other changes move the texts together with the sound.
        let (longer, _) = write(
            &file,
            &TagEdit::default().set(TagKey::Title, "long ".repeat(1000)),
            what,
        );
        let mut without_box = longer.clone();
        for place in places(&longer, BOX_OF_NERO) {
            without_box[place..place + BOX_OF_NERO.len()].copy_from_slice(b"skip");
        }
        assert_eq!(read(&without_box, what).chapters().len(), 3, "{what}");
        count += 1;
    }
    assert!(count > 0);
}
