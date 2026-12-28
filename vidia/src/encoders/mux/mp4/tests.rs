use super::*;
use crate::encoders::{common::FrameDuration, mux::sound::SoundCodec};

/// Bytes of a sample entry in front of the boxes in it.
const BEFORE_BOXES: usize = 86;

#[test]
fn ffv1_has_its_record_in_a_box() {
    let mut stream = VideoStream {
        codec: Codec::Ffv1,
        width: 64,
        height: 48,
        frame_duration: FrameDuration::new(1, 25),
        codec_config: vec![1, 2, 3],
    };
    let mut out = Vec::new();
    sample_entry(&mut out, &stream, &[]);
    assert_eq!(out[..8], *b"\0\0\0\x61FFV1");
    assert_eq!(out[32..36], [0, 64, 0, 48]);
    assert_eq!(out[BEFORE_BOXES..], *b"\0\0\0\x0Bglbl\x01\x02\x03");
    stream.codec_config.clear();
    out.clear();
    sample_entry(&mut out, &stream, &[]);
    assert_eq!(out.len(), BEFORE_BOXES);
}

#[test]
fn sound_lies_between_the_pictures() {
    let stream = VideoStream {
        codec: Codec::Mjpeg,
        width: 64,
        height: 48,
        frame_duration: FrameDuration::new(1, 25),
        codec_config: Vec::new(),
    };
    let sound = SoundStream {
        codec: SoundCodec::Mp3,
        sample_rate: 48_000,
        channels: 2,
        lead: 0,
        codec_config: Vec::new(),
    };
    let muxer = |sound| Mp4Muxer::new(io::Cursor::new(Vec::new()), &stream, sound, Vec::new(), Some(3)).unwrap();
    assert!(muxer(None).write_sound(&[1], 1152).is_err());
    let mut muxer = muxer(Some(&sound));
    for index in 0..3 {
        let packet = EncodedPacket {
            pts: index,
            dts: index,
            key: true,
            data: vec![7; 3],
        };
        muxer.write(&packet).unwrap();
        muxer.write_sound(&[8; 5], 1152).unwrap();
    }
    let data = muxer.finish().unwrap().into_inner();
    let number = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
    let tables: Vec<_> = (0..data.len() - 4)
        .filter(|&at| data[at..].starts_with(b"stco"))
        .collect();
    assert_eq!(tables.len(), 2);
    for index in 0..3 {
        let [picture, sound] = [0, 1].map(|table| number(tables[table] + 12 + 4 * index));
        assert_eq!(data[picture..picture + 3], [7; 3]);
        assert_eq!(data[sound..sound + 5], [8; 5]);
    }
    let movie = data.windows(4).position(|kind| kind == b"moov").unwrap();
    assert!(movie < number(tables[0] + 12), "the index fits in front");
}

/// Kinds of the boxes of a file with so many pictures, and the place of the first one.
fn file(pictures: usize, expected: Option<u32>) -> (Vec<[u8; 4]>, usize, Vec<u8>) {
    let stream = VideoStream {
        codec: Codec::Mjpeg,
        width: 64,
        height: 48,
        frame_duration: FrameDuration::new(1, 25),
        codec_config: Vec::new(),
    };
    let mut muxer = Mp4Muxer::new(io::Cursor::new(Vec::new()), &stream, None, Vec::new(), expected).unwrap();
    for index in 0..pictures {
        let packet = EncodedPacket {
            pts: index as i64,
            dts: index as i64,
            key: index % 2 == 0,
            data: vec![7; 3],
        };
        muxer.write(&packet).unwrap();
    }
    let data = muxer.finish().unwrap().into_inner();
    let number = |at: usize| u32::from_be_bytes(data[at..at + 4].try_into().unwrap()) as usize;
    let mut kinds = Vec::new();
    let mut position = 0;
    while position < data.len() {
        kinds.push(data[position + 4..position + 8].try_into().unwrap());
        position += match number(position) {
            1 => number(position + 12),
            size => size,
        };
    }
    assert_eq!(position, data.len());
    let table = data.windows(4).position(|kind| kind == b"stco").unwrap();
    // behind the kind, the flags and the number of chunks
    let first = number(table + 12);
    (kinds, first, data)
}

#[test]
fn the_index_takes_the_room_in_front() {
    let (kinds, first, data) = file(20, Some(20));
    assert_eq!(kinds, [*b"ftyp", *b"moov", *b"free", *b"mdat"]);
    assert_eq!(data[first..first + 60], [7; 60]);
    let (kinds, first, data) = file(20, None);
    assert_eq!(kinds, [*b"ftyp", *b"mdat", *b"moov"]);
    assert_eq!(data[first..first + 60], [7; 60]);
}

#[test]
fn an_index_without_enough_room_goes_to_the_end() {
    let (kinds, first, data) = file(500, Some(10));
    assert_eq!(kinds, [*b"ftyp", *b"free", *b"mdat", *b"moov"]);
    assert_eq!(data[first..first + 1500], [7; 1500]);
}

#[test]
fn mpeg1_is_named_by_its_descriptor() {
    let mut out = Vec::new();
    mpeg1_entry(&mut out, (352, 240), &[0, 0, 1, 0xB3]);
    assert_eq!(out[4..8], *b"mp4v");
    // the tags of the stream and of its decoder have lengths of four bytes behind them
    let descriptors = &out[BEFORE_BOXES + 12..];
    assert_eq!(
        (descriptors[0], descriptors[8], descriptors[13]),
        (TAG_ES, TAG_DECODER_CONFIG, OBJECT_MPEG1)
    );
    assert!(out.windows(4).any(|bytes| bytes == [0, 0, 1, 0xB3]));
}
