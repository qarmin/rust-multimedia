//! Tracks whose frames are compressed, as most programs store subtitles.

use miniz_oxide::deflate::compress_to_vec_zlib;

use super::{
    MkvDemuxer,
    element::id,
    tracks::Packing,
    writer::{DEFAULT_HEADER, write_element, write_unsigned},
};
use crate::{
    Cancel, Limits,
    containers::{
        Demuxer,
        output::Output,
        rewrite::{Changes, Choice, Kept, Rewrite},
    },
    error::Error,
    media::Packet,
};

const VIDEO: u32 = 1;
const TEXT: u32 = 2;
const DRAWN: u32 = 3;
const TRACKS: [(u32, u64, &[u8]); 3] = [
    (VIDEO, 1, b"V_VP8"),
    (TEXT, 17, b"S_TEXT/UTF8"),
    (DRAWN, 17, b"S_HDMV/PGS"),
];
const LEVEL: u8 = 6;

fn plain(track: u32) -> Vec<u8> {
    format!("what track {track} says again and again and again").into_bytes()
}

fn file_with(frame: impl Fn(u32) -> Vec<u8>) -> Vec<u8> {
    let (mut tracks, mut cluster) = (Vec::new(), Vec::new());
    write_unsigned(&mut cluster, id::TIMESTAMP, 0);
    for (number, kind, codec) in TRACKS {
        let (mut compression, mut encoding, mut encodings, mut entry) = (vec![], vec![], vec![], vec![]);
        write_unsigned(&mut compression, id::COMPRESSION_ALGORITHM, 0);
        write_element(&mut encoding, id::CONTENT_COMPRESSION, &compression);
        write_element(&mut encodings, id::CONTENT_ENCODING, &encoding);
        write_unsigned(&mut entry, id::TRACK_NUMBER, number.into());
        write_unsigned(&mut entry, id::TRACK_TYPE, kind);
        write_element(&mut entry, id::CODEC_ID, codec);
        write_element(&mut entry, id::CONTENT_ENCODINGS, &encodings);
        write_element(&mut tracks, id::TRACK_ENTRY, &entry);
        let mut block = vec![0x80 | number as u8, 0, 0, 0x80];
        block.extend(frame(number));
        write_element(&mut cluster, id::SIMPLE_BLOCK, &block);
    }
    let (mut segment, mut file) = (Vec::new(), DEFAULT_HEADER.to_vec());
    write_element(&mut segment, id::TRACKS, &tracks);
    write_element(&mut segment, id::CLUSTER, &cluster);
    write_element(&mut file, id::SEGMENT, &segment);
    file
}

fn open(file: &[u8]) -> MkvDemuxer<'_> {
    MkvDemuxer::new(file, Limits::default(), &Cancel::default()).unwrap()
}

fn packets(demuxer: &mut MkvDemuxer<'_>) -> Vec<(u32, Vec<u8>)> {
    std::iter::from_fn(|| demuxer.next_packet().unwrap())
        .map(|packet| (packet.track, packet.data.into_owned()))
        .collect()
}

#[test]
fn compressed_tracks_are_the_same_in_a_new_file() {
    let packed = |track| compress_to_vec_zlib(&plain(track), LEVEL);
    let file = file_with(packed);
    let mut demuxer = open(&file);
    let expected = vec![(VIDEO, plain(VIDEO)), (TEXT, plain(TEXT)), (DRAWN, packed(DRAWN))];
    assert_eq!(packets(&mut demuxer), expected);

    let mut new = Vec::new();
    let mut choose = |_: &Packet<'_>| {
        Choice::Keep(Kept {
            key: true,
            ..Kept::default()
        })
    };
    let mut sink = |output: Output<'_>| {
        output.write_to(&mut new).unwrap();
        Ok(())
    };
    demuxer.rewrite(&mut choose, &Changes::default(), &mut sink).unwrap();
    let mut demuxer = open(&new);
    assert_eq!(packets(&mut demuxer), expected);
    let packings: Vec<_> = demuxer.tracks.iter().map(|track| track.packing).collect();
    assert_eq!(packings, [Packing::None, Packing::None, Packing::Kept]);
}

#[test]
fn damage_in_compressed_frames_is_told() {
    let file = file_with(|track| {
        let mut packed = compress_to_vec_zlib(&plain(track), LEVEL);
        packed.truncate(packed.len() / 2);
        packed
    });
    let mut demuxer = open(&file);
    assert!(matches!(demuxer.next_packet(), Err(Error::Malformed { .. })));
    let small = Limits {
        max_packet_bytes: 40,
        ..Limits::default()
    };
    let file = file_with(|track| compress_to_vec_zlib(&plain(track), LEVEL));
    let mut demuxer = MkvDemuxer::new(&file, small, &Cancel::default()).unwrap();
    assert!(matches!(demuxer.next_packet(), Err(Error::LimitExceeded { .. })));
}
