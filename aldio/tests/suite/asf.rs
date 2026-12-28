//! WMA files: their tags stand in the description in front of the sound, which has to stay readable. The sound is not decoded.

use std::{io::Cursor, ops::Range, time::Duration};

use aldio::{
    Control, ErrorKind, Result,
    check::{CheckOptions, Verdict, check},
    containers, probe,
    tags::{self, Chapter, Picture, TagEdit, TagFormat, TagKey, TagOptions, Tags},
};

use crate::samples::samples;

/// Name and length of an object.
const HEADER_BYTES: usize = 24;
const TOP_BYTES: usize = 30;
const TOP_LENGTH: Range<usize> = 16..24;
const TOP_COUNT: Range<usize> = 24..28;
const EXTENSION: [u8; 16] = *b"\xb5\x03\xbf\x5f\x2e\xa9\xcf\x11\x8e\xe3\0\xc0\x0c\x20\x53\x65";
const METADATA: [u8; 16] = *b"\xea\xcb\xf8\xc5\xaf\x5b\x77\x48\x84\x67\xaa\x8c\x44\xfa\x4c\xca";
const SIGNATURE: [u8; 16] = *b"\xfc\xb3\x11\x22\x23\xbd\xd2\x11\xb4\xb7\0\xa0\xc9\x55\xfc\x6e";
const INDEX: [u8; 16] = *b"\xd3\x29\xe2\xd6\xda\x35\xd1\x11\x90\x34\0\xa0\xc9\x03\x49\xbe";

fn sample() -> Vec<u8> {
    let found = samples("unsupported")
        .into_iter()
        .find(|sample| sample.name == "speech.wma");
    found.unwrap().data
}

fn number(data: &[u8], place: usize) -> usize {
    u64::from_le_bytes(data[place..place + 8].try_into().unwrap()) as usize
}

fn read(data: &[u8]) -> Tags {
    let options = TagOptions {
        pictures: true,
        ..TagOptions::default()
    };
    let found = tags::read(data, &options).unwrap();
    assert!(found.problems.is_empty(), "{:?}", found.problems);
    found
}

fn edited(data: &[u8], edit: &TagEdit) -> Result<Vec<u8>> {
    let plan = tags::plan(data, edit, &Control::default())?;
    let mut new = Cursor::new(Vec::new());
    plan.write(data, &mut new, &Control::default())?;
    let new = new.into_inner();
    let old_header = number(data, TOP_LENGTH.start);
    let new_header = number(&new, TOP_LENGTH.start);
    assert_eq!(data[old_header..], new[new_header..], "the sound was changed");
    assert_eq!(objects(&new[..new_header]).len(), count_of(&new));
    Ok(new)
}

fn count_of(data: &[u8]) -> usize {
    u32::from_le_bytes(data[TOP_COUNT].try_into().unwrap()) as usize
}

/// Places of the objects in the first one.
fn objects(header: &[u8]) -> Vec<Range<usize>> {
    let mut places = Vec::new();
    let mut start = TOP_BYTES;
    while start < header.len() {
        let end = start + number(header, start + 16);
        places.push(start..end);
        start = end;
    }
    assert_eq!(start, header.len());
    places
}

fn object(name: [u8; 16], body: &[u8]) -> Vec<u8> {
    let mut object = name.to_vec();
    object.extend(((HEADER_BYTES + body.len()) as u64).to_le_bytes());
    object.extend(body);
    object
}

/// Puts an object to the end of the first one.
fn with_object(data: &[u8], object: &[u8]) -> Vec<u8> {
    let header = number(data, TOP_LENGTH.start);
    let mut new = data.to_vec();
    new.splice(header..header, object.iter().copied());
    new[TOP_LENGTH].copy_from_slice(&((header + object.len()) as u64).to_le_bytes());
    let count = count_of(data) as u32 + 1;
    new[TOP_COUNT].copy_from_slice(&count.to_le_bytes());
    new
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

#[test]
fn the_description_is_read() {
    let data = sample();
    let info = probe(&*data, &Control::default()).unwrap();
    let track = &info.tracks[0];
    assert_eq!(info.format.to_string(), "asf");
    assert_eq!(
        (track.samples, track.codec.to_string().as_str()),
        (Some(32_000), "wmav2")
    );

    let found = read(&data);
    assert_eq!(found.list.len(), 1);
    assert_eq!(found.list[0].format, TagFormat::Asf);
    // ffmpeg writes the title twice.
    assert_eq!(found.all(&TagKey::Title).collect::<Vec<_>>(), ["a title"]);
    assert_eq!(found.get(&TagKey::TrackNumber), Some("3"));
    assert_eq!(found.get(&TagKey::TrackTotal), Some("12"));
}

#[test]
fn packets_that_are_missing_are_found() {
    let data = sample();
    for end in [data.len() - 1, data.len() / 2, 500, 20] {
        let report = check(&data[..end], &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Damaged, "up to {end}");
    }
}

#[test]
fn a_seek_leads_to_the_packet_of_its_time() {
    let data = sample();
    let mut demuxer = containers::open(&*data, &Control::default()).unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        packets.push((packet.offset, packet.time.unwrap()));
    }
    assert!(packets.len() > 3);
    for time in (0..32_000).step_by(777) {
        demuxer.seek(1, time).unwrap();
        let expected = packets.iter().rev().find(|(_, start)| *start <= time).unwrap();
        let packet = demuxer.next_packet().unwrap().unwrap();
        // The times are rounded, the place may be the packet before.
        assert!(packet.offset <= expected.0 && packet.duration.unwrap() as i64 + packet.time.unwrap() >= time);
    }
}

#[test]
fn long_and_several_values_come_back() {
    let data = sample();
    let long = "words ".repeat(20_000);
    let mut cover = b"\xff\xd8\xff\xe0".to_vec();
    cover.resize(100_000, 0x55);
    let mut back = Picture::front(cover.clone());
    back.kind = Picture::BACK_COVER;
    back.description = "the back".to_owned();
    let mut edit = TagEdit::default()
        .set_all(TagKey::Artist, vec!["One".to_owned(), "Two".to_owned()])
        .set(TagKey::Comment, long.as_str())
        .set(TagKey::DiscNumber, "1")
        .set(TagKey::DiscTotal, "2")
        .set(TagKey::Compilation, "1");
    edit.pictures = Some(vec![Picture::front(cover), back]);
    let new = edited(&data, &edit).unwrap();
    let found = read(&new);
    assert_eq!(found.all(&TagKey::Artist).collect::<Vec<_>>(), ["One", "Two"]);
    assert_eq!(found.get(&TagKey::Comment), Some(long.as_str()));
    assert_eq!(found.get(&TagKey::DiscNumber), Some("1"));
    assert_eq!(found.get(&TagKey::DiscTotal), Some("2"));
    assert_eq!(found.get(&TagKey::Compilation), Some("1"));
    assert_eq!(found.get(&TagKey::Title), Some("a title"));
    assert_eq!(found.pictures().cloned().collect::<Vec<_>>(), edit.pictures.unwrap());

    let new = edited(&new, &TagEdit::default().remove(TagKey::DiscNumber)).unwrap();
    assert_eq!(read(&new).get(&TagKey::DiscNumber), None);
    assert_eq!(read(&new).get(&TagKey::DiscTotal), Some("2"));
}

#[test]
fn the_size_of_the_file_is_told_anew() {
    const FILE_PROPERTIES: [u8; 4] = [0xa1, 0xdc, 0xab, 0x8c];
    let new = edited(&sample(), &TagEdit::default().set(TagKey::Album, "an album")).unwrap();
    let header = &new[..number(&new, TOP_LENGTH.start)];
    let places = objects(header);
    let properties = places
        .iter()
        .find(|place| header[place.start..].starts_with(&FILE_PROPERTIES));
    assert_eq!(number(&new, properties.unwrap().start + 40), new.len());
}

/// How a stream was coded is written like a tag.
#[test]
fn attributes_of_streams_are_no_tags() {
    let (name, stream, is_true) = (utf16("IsVBR\0"), 1_u16, 1_u16);
    let mut body = 1_u16.to_le_bytes().to_vec();
    body.extend([0, 0]);
    body.extend(stream.to_le_bytes());
    body.extend((name.len() as u16).to_le_bytes());
    body.extend(2_u16.to_le_bytes());
    body.extend(2_u32.to_le_bytes());
    body.extend(&name);
    body.extend(is_true.to_le_bytes());
    let metadata = object(METADATA, &body);

    let mut data = sample();
    let header = number(&data, TOP_LENGTH.start);
    let places = objects(&data[..header]);
    let extension = places
        .into_iter()
        .find(|place| data[place.clone()].starts_with(&EXTENSION));
    let extension = extension.unwrap();
    assert_eq!(extension.len(), HEADER_BYTES + 22);
    let len = extension.len() + metadata.len();
    data[extension.start + 16..extension.start + 24].copy_from_slice(&(len as u64).to_le_bytes());
    data[extension.end - 4..extension.end].copy_from_slice(&(metadata.len() as u32).to_le_bytes());
    data[TOP_LENGTH].copy_from_slice(&((header + metadata.len()) as u64).to_le_bytes());
    data.splice(extension.end..extension.end, metadata.iter().copied());

    let is_there = |data: &[u8]| data.windows(metadata.len()).any(|window| window == metadata);
    assert_eq!(read(&data).get(&TagKey::Custom("IsVBR".to_owned())), None);
    let clear = TagEdit {
        is_clear: true,
        ..TagEdit::default()
    };
    let cleared = edited(&data, &clear).unwrap();
    assert_eq!(read(&cleared).list[0].fields, []);
    assert!(is_there(&cleared));
}

#[test]
fn what_a_change_would_break_is_refused() {
    let edit = TagEdit::default().set(TagKey::Album, "an album ".repeat(100));
    let kind = |data: &[u8]| edited(data, &edit).map_err(|error| error.kind()).err();
    let signed = with_object(&sample(), &object(SIGNATURE, &[0; 40]));
    assert_eq!(kind(&signed), Some(ErrorKind::Unsupported));

    let mut indexed = sample();
    indexed.extend(object(INDEX, &[0; 40]));
    assert_eq!(kind(&indexed), Some(ErrorKind::Unsupported));
    // Nothing moves when the tags fit.
    let roomy = edited(&sample(), &TagEdit::default().set(TagKey::Album, "an album")).unwrap();
    let mut indexed = roomy;
    indexed.extend(object(INDEX, &[0; 40]));
    assert_eq!(kind(&indexed), Some(ErrorKind::Unsupported));
    edited(&indexed, &TagEdit::default().set(TagKey::Album, "another")).unwrap();
}

/// Marks as ffmpeg writes them: their times are ahead by the preroll, 3.1 seconds.
#[test]
fn marks_are_chapters() {
    const MARKERS: [u8; 16] = *b"\x01\xcd\x87\xf4\x51\xa9\xcf\x11\x8e\xe6\0\xc0\x0c\x20\x53\x65";
    const PREROLL_TICKS: u64 = 31_000_000;
    let marker = |time: u64, title: &str| {
        let title: Vec<_> = title.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
        [
            &[0; 8][..],
            &(time + PREROLL_TICKS).to_le_bytes(),
            &(title.len() as u16 + 12).to_le_bytes(),
            &[0; 8],
            &(title.len() as u32 / 2).to_le_bytes(),
            &title,
        ]
        .concat()
    };
    let body = [
        &[0; 16][..],
        &2_u32.to_le_bytes(),
        &[0; 4],
        &marker(15_000_000, "Zwei"),
        &marker(0, "First"),
    ]
    .concat();
    let object = [&MARKERS[..], &(body.len() as u64 + 24).to_le_bytes(), &body].concat();
    let mut data = sample();
    let header = number(&data, TOP_LENGTH.start) + object.len();
    let count = count_of(&data) as u32 + 1;
    data.splice(TOP_BYTES..TOP_BYTES, object);
    data[TOP_LENGTH].copy_from_slice(&(header as u64).to_le_bytes());
    data[TOP_COUNT].copy_from_slice(&count.to_le_bytes());
    let look = |data: &[u8]| {
        let found = read(data);
        let found: Vec<_> = found
            .chapters()
            .iter()
            .map(|chapter| (chapter.start.as_millis(), chapter.title.clone()))
            .collect();
        assert_eq!(found, [(0, "First".to_owned()), (1500, "Zwei".to_owned())]);
    };
    look(&data);
    look(&edited(&data, &TagEdit::default().set(TagKey::Title, "title")).unwrap());

    let chapter = |milliseconds, title: &str| Chapter {
        start: Duration::from_millis(milliseconds),
        end: None,
        title: title.to_owned(),
    };
    let with = |chapters: Vec<Chapter>| TagEdit {
        chapters: Some(chapters),
        ..TagEdit::default()
    };
    let written = vec![chapter(1500, "Zwei"), chapter(0, "First")];
    look(&edited(&sample(), &with(written.clone())).unwrap());
    let renewed = edited(&data, &with(written)).unwrap();
    look(&renewed);
    // The marks name the place of the first packet.
    let place = renewed
        .windows(MARKERS.len())
        .position(|bytes| bytes == MARKERS)
        .unwrap();
    assert_eq!(
        number(&renewed, place + HEADER_BYTES + 24),
        number(&renewed, TOP_LENGTH.start) + 50
    );
    let removed = edited(&renewed, &with(Vec::new())).unwrap();
    assert!(read(&removed).chapters().is_empty());
    assert!(!removed.windows(MARKERS.len()).any(|bytes| bytes == MARKERS));
}
