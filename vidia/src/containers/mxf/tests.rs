use super::{
    klv::tests::{essence, klv},
    *,
};
use crate::media::AudioCodec;

const PICTURES: u32 = 0x1501_1701;
const SOUND: u32 = 0x1601_0101;
const CLIP_OF_SOUND: u32 = 0x1601_0201;
const PACKAGE: [u8; 32] = [7; 32];
const HEADER: u8 = 2;
const FOOTER: u8 = 4;
const CLOSED: u8 = 4;
const UNITS: usize = 6;
/// Bytes of 40 ms of 48 kHz with one channel of 16 bits.
const SOUND_BYTES: usize = 1920 * 2;

fn id(number: u8) -> [u8; 16] {
    [number; 16]
}

fn set(kind: u8, items: &[(u16, &[u8])]) -> Vec<u8> {
    let mut value = Vec::new();
    for (tag, item) in items {
        value.extend(tag.to_be_bytes());
        value.extend((item.len() as u16).to_be_bytes());
        value.extend_from_slice(item);
    }
    let key = [6, 14, 43, 52, 2, 0x53, 1, 1, 13, 1, 1, 1, 1, 1, kind, 0];
    klv(key, &value)
}

fn references(ids: &[u8]) -> Vec<u8> {
    let mut bytes = (ids.len() as u32).to_be_bytes().to_vec();
    bytes.extend(16_u32.to_be_bytes());
    bytes.extend(ids.iter().flat_map(|&number| id(number)));
    bytes
}

fn ratio(upper: u32, lower: u32) -> Vec<u8> {
    [upper.to_be_bytes(), lower.to_be_bytes()].concat()
}

const fn container(mapping: u8) -> [u8; 16] {
    [6, 14, 43, 52, 4, 1, 1, 1, 13, 1, 3, 1, 2, mapping, 1, 0]
}

/// Of uncompressed sound, as `GStreamer` writes it.
const UNDEFINED_CODING: [u8; 16] = [6, 14, 43, 52, 4, 1, 1, 1, 4, 2, 2, 1, 0x7F, 0, 0, 0];

/// Pictures of `ProRes` with 25 a second and uncompressed sound with this number of its elements.
fn metadata(sound: u32) -> Vec<u8> {
    let length = (UNITS as i64).to_be_bytes();
    let rate = ratio(25, 1);
    let track = |own: u8, number: u32, sequence: u8| {
        let track_id = u32::from(own).to_be_bytes();
        let sequence = id(sequence);
        set(
            0x3B,
            &[
                (0x3C0A, &id(own)),
                (0x4801, &track_id),
                (0x4804, &number.to_be_bytes()),
                (0x4803, &sequence),
                (0x4B01, &rate),
                (0x4B02, &[0; 8]),
            ],
        )
    };
    let number = u32::to_be_bytes;
    [
        set(0x23, &[(0x3C0A, &id(1)), (0x2701, &PACKAGE), (0x3F07, &number(1))]),
        set(
            0x37,
            &[
                (0x3C0A, &id(2)),
                (0x4401, &PACKAGE),
                (0x4403, &references(&[3, 4])),
                (0x4701, &id(5)),
            ],
        ),
        track(3, PICTURES, 8),
        track(4, sound, 8),
        set(0x0F, &[(0x3C0A, &id(8)), (0x0202, &length)]),
        set(0x44, &[(0x3C0A, &id(5)), (0x3F01, &references(&[6, 7]))]),
        set(
            0x28,
            &[
                (0x3C0A, &id(6)),
                (0x3006, &number(3)),
                (0x3004, &container(0x1C)),
                (0x3203, &number(1920)),
                (0x3202, &number(1080)),
                (0x320C, &[0]),
                (0x320E, &ratio(16, 9)),
            ],
        ),
        set(
            0x48,
            &[
                (0x3C0A, &id(7)),
                (0x3006, &number(4)),
                (0x3004, &container(6)),
                (0x3D01, &number(16)),
                (0x3D03, &ratio(48000, 1)),
                (0x3D06, &UNDEFINED_CODING),
                (0x3D07, &number(1)),
            ],
        ),
    ]
    .concat()
}

fn partition(kind: u8, footer: usize, metadata_size: usize, body: u32) -> Vec<u8> {
    let mut value = vec![0, 1, 0, 3, 0, 0, 0, 1];
    let this = if kind == FOOTER { footer } else { 0 };
    for number in [this, 0, footer, metadata_size, 0] {
        value.extend((number as u64).to_be_bytes());
    }
    value.extend([0; 4]);
    value.extend([0; 8]);
    value.extend(body.to_be_bytes());
    value.extend([0; 16]);
    value.extend([0, 0, 0, 0, 0, 0, 0, 16]);
    klv([6, 14, 43, 52, 2, 5, 1, 1, 13, 1, 2, 1, 1, kind, CLOSED, 0], &value)
}

fn frame(number: usize) -> Vec<u8> {
    let size = 20 + number;
    let mut bytes = (size as u32).to_be_bytes().to_vec();
    bytes.extend(b"icpf");
    bytes.resize(size, number as u8);
    bytes
}

fn index(offsets: &[usize]) -> Vec<u8> {
    let mut entries = (offsets.len() as u32).to_be_bytes().to_vec();
    entries.extend(11_u32.to_be_bytes());
    for &offset in offsets {
        entries.extend([0, 0, 0x80]);
        entries.extend((offset as u64).to_be_bytes());
    }
    let items: [(u16, &[u8]); 4] = [
        (0x3F07, &1_u32.to_be_bytes()),
        (0x3F0C, &0_i64.to_be_bytes()),
        (0x3F0D, &(offsets.len() as i64).to_be_bytes()),
        (0x3F0A, &entries),
    ];
    let mut value = Vec::new();
    for (tag, item) in items {
        value.extend(tag.to_be_bytes());
        value.extend((item.len() as u16).to_be_bytes());
        value.extend_from_slice(item);
    }
    klv([6, 14, 43, 52, 2, 0x53, 1, 1, 13, 1, 2, 1, 1, 16, 1, 0], &value)
}

/// A whole file around this essence. `index` has the offsets of the edit units.
fn file(sound: u32, essence: &[u8], offsets: Option<&[usize]>) -> Vec<u8> {
    let metadata = metadata(sound);
    let footer = partition(HEADER, 0, 0, 1).len() + metadata.len() + essence.len();
    let mut bytes = partition(HEADER, footer, metadata.len(), 1);
    bytes.extend(metadata);
    bytes.extend_from_slice(essence);
    assert_eq!(bytes.len(), footer);
    bytes.extend(partition(FOOTER, footer, 0, 0));
    bytes.extend(offsets.map(index).unwrap_or_default());
    let mut pairs = Vec::new();
    for (body, place) in [(1_u32, 0), (0, footer)] {
        pairs.extend(body.to_be_bytes());
        pairs.extend((place as u64).to_be_bytes());
    }
    let table = klv(
        [6, 14, 43, 52, 2, 5, 1, 1, 13, 1, 2, 1, 1, 17, 1, 0],
        &[&pairs[..], &[0; 4]].concat(),
    );
    let length = table.len() as u32;
    bytes.extend_from_slice(&table[..table.len() - 4]);
    bytes.extend(length.to_be_bytes());
    bytes
}

/// Edit units with a picture and its sound, and where each begins.
fn interleaved() -> (Vec<u8>, Vec<usize>) {
    let mut bytes = Vec::new();
    let mut offsets = Vec::new();
    for number in 0..UNITS {
        offsets.push(bytes.len());
        bytes.extend(klv(essence(PICTURES), &frame(number)));
        bytes.extend(klv(essence(SOUND), &[number as u8; SOUND_BYTES]));
    }
    (bytes, offsets)
}

fn open(data: &[u8]) -> MxfDemuxer<'_> {
    MxfDemuxer::new(data, Limits::default(), &Cancel::default()).unwrap()
}

/// Track, time and size of all packets, and how many errors came between them.
fn read(demuxer: &mut MxfDemuxer<'_>) -> (Vec<(u32, i64, usize)>, usize) {
    let mut packets = Vec::new();
    let mut errors = 0;
    loop {
        match demuxer.next_packet() {
            Ok(Some(packet)) => packets.push((packet.track, packet.pts.unwrap(), packet.data.len())),
            Ok(None) => return (packets, errors),
            Err(_) => errors += 1,
        }
    }
}

fn expected(units: impl IntoIterator<Item = usize>) -> Vec<(u32, i64, usize)> {
    let packets = units
        .into_iter()
        .flat_map(|unit| [(1, unit as i64, 20 + unit), (2, unit as i64, SOUND_BYTES)]);
    packets.collect()
}

#[test]
fn metadata_describe_the_tracks() {
    let (essence, _) = interleaved();
    let file = file(SOUND, &essence, None);
    let demuxer = open(&file);
    let [pictures, sound] = &demuxer.info().tracks[..] else {
        panic!("{:?}", demuxer.info());
    };
    let video = pictures.video().unwrap();
    assert_eq!(
        (video.codec, video.width, video.height),
        (VideoCodec::Prores, 1920, 1080)
    );
    assert_eq!(pictures.time_base, TimeBase::new(1, 25));
    assert_eq!(pictures.nominal_frame_rate, Some(25.0));
    assert_eq!(pictures.duration, Some(std::time::Duration::from_millis(240)));
    let kind = TrackKind::Audio {
        codec: AudioCodec::Other,
        sample_rate: 48000,
        channels: 1,
    };
    assert_eq!(sound.kind, kind);
}

#[test]
fn edit_units_give_a_packet_of_every_track() {
    let (essence, offsets) = interleaved();
    let file = file(SOUND, &essence, Some(&offsets));
    let mut demuxer = open(&file);
    assert_eq!(read(&mut demuxer), (expected(0..UNITS), 0));
    demuxer.rewind();
    assert_eq!(read(&mut demuxer), (expected(0..UNITS), 0));
}

#[test]
fn something_else_may_stand_in_front() {
    let (essence, offsets) = interleaved();
    let mut data = b"run-in".to_vec();
    data.extend(file(SOUND, &essence, Some(&offsets)));
    let mut demuxer = open(&data);
    assert_eq!(read(&mut demuxer), (expected(0..UNITS), 0));
    demuxer.seek(1, 4).unwrap();
    assert_eq!(demuxer.next_packet().unwrap().unwrap().pts, Some(4));
}

#[test]
fn a_seek_works_with_an_index_and_without() {
    let (essence, offsets) = interleaved();
    for offsets in [Some(&offsets[..]), None] {
        let file = file(SOUND, &essence, offsets);
        let mut demuxer = open(&file);
        for (track, size) in [(1, 23), (2, SOUND_BYTES)] {
            demuxer.seek(track, 3).unwrap();
            let packet = demuxer.next_packet().unwrap().unwrap();
            assert_eq!((packet.track, packet.pts, packet.data.len()), (track, Some(3), size));
            assert_eq!(demuxer.next_packet().unwrap().unwrap().track, track);
        }
        demuxer.seek(1, 100).unwrap();
        assert_eq!(demuxer.next_packet().unwrap().unwrap().pts, Some(UNITS as i64 - 1));
    }
}

#[test]
fn a_cut_file_is_reported_once() {
    let (essence, offsets) = interleaved();
    let whole = file(SOUND, &essence, Some(&offsets));
    let first = partition(HEADER, 0, 0, 1).len() + metadata(SOUND).len();
    // between two edit units and in the middle of a picture
    for cut in [first + offsets[4], first + offsets[4] + 30] {
        let mut demuxer = open(&whole[..cut]);
        assert_eq!(read(&mut demuxer), (expected(0..4), 1), "{cut}");
    }
}

#[test]
fn reading_goes_on_behind_damage() {
    let (essence, offsets) = interleaved();
    let first = partition(HEADER, 0, 0, 1).len() + metadata(SOUND).len();
    for (index, left) in [(Some(&offsets[..]), 3..UNITS), (None, 0..0)] {
        let mut data = file(SOUND, &essence, index);
        // the key of the picture of the third edit unit
        data[first + offsets[2]] = 0xFF;
        let mut demuxer = open(&data);
        let (packets, errors) = read(&mut demuxer);
        assert_eq!(errors, 1);
        if index.is_some() {
            assert_eq!(packets, expected((0..2).chain(left)));
        } else {
            assert_eq!(packets.len(), 2 * UNITS - 1);
        }
    }
}

#[test]
fn sound_in_one_piece_is_cut_into_packets() {
    let mut essence = klv(klv::tests::essence(PICTURES), &frame(0));
    let place = essence.len();
    essence.extend(klv(klv::tests::essence(CLIP_OF_SOUND), &[1; 3 * SOUND_BYTES - 1000]));
    let data = file(CLIP_OF_SOUND, &essence, None);
    let mut demuxer = open(&data);
    let packets = [
        (1, 0, 20),
        (2, 0, SOUND_BYTES),
        (2, 1920, SOUND_BYTES),
        (2, 3840, SOUND_BYTES - 1000),
    ];
    assert_eq!(read(&mut demuxer), (packets.to_vec(), 0));
    assert_eq!(demuxer.info().tracks[1].time_base, TimeBase::new(1, 48000));
    demuxer.seek(2, 2000).unwrap();
    assert_eq!(demuxer.next_packet().unwrap().unwrap().pts, Some(1920));

    let first = partition(HEADER, 0, 0, 1).len() + metadata(CLIP_OF_SOUND).len();
    let mut demuxer = open(&data[..first + place + 25 + SOUND_BYTES]);
    let (packets, errors) = read(&mut demuxer);
    assert_eq!((packets.len(), errors), (3, 1));
}

#[test]
fn sound_of_d10_is_taken_out_of_its_words() {
    const WORDS_OF_SOUND: u32 = 0x0601_1001;
    const SAMPLES: u8 = 3;
    // the first channel has the only sound, the others are not valid
    let mut element = vec![0, SAMPLES, 0, 1];
    for sample in 1..=u32::from(SAMPLES) {
        element.extend((sample << 12).to_le_bytes());
        element.extend((1..8_u32).flat_map(u32::to_le_bytes));
    }
    let essence = [
        klv(essence(PICTURES), &frame(0)),
        klv(essence(WORDS_OF_SOUND), &element),
        klv(essence(WORDS_OF_SOUND), &[0, 0, 0, 1]),
    ]
    .concat();
    let data = file(WORDS_OF_SOUND, &essence, None);
    let mut demuxer = open(&data);
    assert_eq!(demuxer.next_packet().unwrap().unwrap().track, 1);
    let packet = demuxer.next_packet().unwrap().unwrap();
    assert_eq!((packet.track, &*packet.data), (2, &[1, 0, 2, 0, 3, 0][..]));
    assert!(demuxer.next_packet().unwrap().is_none());
}

#[test]
fn partitions_tell_where_the_essence_begins() {
    let (essence, _) = interleaved();
    let data = file(SOUND, &essence, None);
    let header = Partition::parse(&data, &Klv::parse(&data, 0).unwrap()).unwrap();
    let layout = Layout::read(&data, 0, &header, &Cancel::default()).unwrap();
    assert_eq!(layout.partitions.len(), 2);
    assert_eq!(layout.place_of(1, 0), None);
    let start = layout.start_of(1).unwrap();
    assert_eq!(Klv::parse(&data, start).unwrap().kind, Kind::Essence(PICTURES));
}

#[test]
fn a_file_without_essence_is_unsupported() {
    let data = partition(HEADER, 0, 0, 0);
    let error = MxfDemuxer::new(&data, Limits::default(), &Cancel::default()).unwrap_err();
    assert!(matches!(error, Error::Unsupported(_)));
}
