//! A cluster whose checksum tells which byte is wrong is read as if nothing had happened to it.

use super::{
    CRC_BYTES, MkvDemuxer,
    element::id,
    writer::{DEFAULT_HEADER, write_element, write_unsigned},
};
use crate::{
    Cancel, Limits,
    containers::{Demuxer, rewrite::Rewrite},
};

const TRACK: u8 = 1;
const CLUSTER_TIME: u64 = 1000;
const KEY: u8 = 0x80;

fn block(time: u8, flags: u8, data: &[u8]) -> Vec<u8> {
    [&[0x80 | TRACK, 0, time, flags][..], data].concat()
}

/// The file and where the part of the cluster is that the checksum covers, which goes on to the end.
fn file() -> (Vec<u8>, usize) {
    let (mut entry, mut tracks) = (Vec::new(), Vec::new());
    write_unsigned(&mut entry, id::TRACK_NUMBER, TRACK.into());
    write_unsigned(&mut entry, id::TRACK_TYPE, 1);
    write_element(&mut entry, id::CODEC_ID, b"V_VP8");
    write_element(&mut tracks, id::TRACK_ENTRY, &entry);

    let (mut covered, mut group) = (Vec::new(), Vec::new());
    write_unsigned(&mut covered, id::TIMESTAMP, CLUSTER_TIME);
    write_element(&mut covered, id::SIMPLE_BLOCK, &block(0, KEY, b"key picture"));
    write_element(&mut group, id::BLOCK, &block(40, 0, b"another one"));
    write_unsigned(&mut group, id::BLOCK_DURATION, 33);
    write_element(&mut group, id::REFERENCE_BLOCK, &[0xD8]);
    write_element(&mut covered, id::BLOCK_GROUP, &group);
    write_element(&mut covered, id::SIMPLE_BLOCK, &block(80, 0, b"the last one"));

    let mut cluster = Vec::new();
    write_element(&mut cluster, id::CRC32, &crc32fast::hash(&covered).to_le_bytes());
    cluster.extend(&covered);
    let (mut segment, mut file) = (Vec::new(), DEFAULT_HEADER.to_vec());
    write_element(&mut segment, id::TRACKS, &tracks);
    write_element(&mut segment, id::CLUSTER, &cluster);
    write_element(&mut file, id::SEGMENT, &segment);
    let start = file.len() - covered.len();
    (file, start)
}

#[derive(Debug, Clone, PartialEq)]
struct Told {
    pts: Option<i64>,
    end: Option<i64>,
    key: bool,
    data: Vec<u8>,
}

/// All packets, and the number of errors on the way.
fn read(file: &[u8]) -> (Vec<Told>, usize) {
    let mut demuxer = MkvDemuxer::new(file, Limits::default(), &Cancel::default()).unwrap();
    demuxer.verify_checksums(true);
    let (mut packets, mut errors) = (Vec::new(), 0);
    loop {
        match demuxer.next_packet() {
            Ok(Some(packet)) => packets.push(Told {
                pts: packet.pts,
                end: demuxer.last_details().end,
                key: packet.key,
                data: packet.data.into_owned(),
            }),
            Ok(None) => return (packets, errors),
            Err(_) => errors += 1,
        }
    }
}

#[test]
fn any_wrong_byte_of_a_cluster_is_corrected() {
    const DIFFERENCE: u8 = 0x24;
    let (file, start) = file();
    let (expected, errors) = read(&file);
    assert_eq!(errors, 0);
    let times: Vec<_> = expected.iter().map(|told| (told.pts, told.end, told.key)).collect();
    let time = CLUSTER_TIME as i64;
    assert_eq!(
        times,
        [
            (Some(time), None, true),
            (Some(time + 40), Some(time + 73), false),
            (Some(time + 80), None, false)
        ]
    );
    for at in start - CRC_BYTES..file.len() {
        let mut damaged = file.clone();
        damaged[at] ^= DIFFERENCE;
        // the first ones are of the checksum itself, which nothing else has to suffer for
        assert_eq!(read(&damaged), (expected.clone(), 1), "byte {at}");
    }
}
