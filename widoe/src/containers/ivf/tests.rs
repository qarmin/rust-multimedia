use super::*;
use crate::media::TimeBase;

const FRAMES: usize = 6;
const HEADER: usize = 32;
const SIZE: usize = 20;
const STEP: usize = FRAME_HEADER + SIZE;

/// Frames of 20 bytes, each full of its number, the first and the fourth are key frames of VP8 with 16x8 samples.
fn file() -> Vec<u8> {
    let mut data = b"DKIF\0\0\x20\0VP80".to_vec();
    data.extend_from_slice(&[16, 0, 8, 0]);
    for number in [30_u32, 1, FRAMES as u32, 0] {
        data.extend_from_slice(&number.to_le_bytes());
    }
    for number in 0..FRAMES as u8 {
        data.extend_from_slice(&(SIZE as u32).to_le_bytes());
        data.extend_from_slice(&u64::from(number).to_le_bytes());
        let mut frame = [2 * number + 1; SIZE];
        if number % 3 == 0 {
            frame[..10].copy_from_slice(&[0x10, 0, 0, 0x9D, 0x01, 0x2A, 16, 0, 8, 0]);
        }
        data.extend_from_slice(&frame);
    }
    data
}

fn open(data: &[u8]) -> IvfDemuxer<'_> {
    IvfDemuxer::new(data, Limits::default(), &Cancel::default()).unwrap()
}

/// The times of the packets and the places of the errors, in their order.
fn read(demuxer: &mut IvfDemuxer<'_>) -> Vec<Result<i64, u64>> {
    std::iter::from_fn(|| match demuxer.next_packet() {
        Ok(packet) => packet.map(|packet| Ok(packet.pts.unwrap())),
        Err(Error::Malformed { offset, .. } | Error::Truncated { offset, .. }) => Some(Err(offset)),
        Err(error) => panic!("{error}"),
    })
    .collect()
}

#[test]
fn a_wrong_size_costs_no_frame() {
    let at = HEADER + 2 * STEP;
    let expected = [Ok(0), Ok(1), Err(at as u64), Ok(2), Ok(3), Ok(4), Ok(5)];
    // over the end of the file, into the frame behind
    for size in [u32::MAX, SIZE as u32 + 7] {
        let mut data = file();
        data[at..at + 4].copy_from_slice(&size.to_le_bytes());
        let mut demuxer = open(&data);
        assert_eq!(read(&mut demuxer), expected, "{size}");
        demuxer.rewind();
        let third = std::iter::repeat_with(|| demuxer.next_packet())
            .filter_map(Result::ok)
            .flatten()
            .nth(2);
        assert_eq!(*third.unwrap().data, [5; SIZE]);
    }
}

#[cfg(all(feature = "vp8", feature = "repair"))]
#[test]
fn a_lost_frame_leaves_a_gap() {
    let at = HEADER + STEP;
    let mut data = file();
    data[at..at + FRAME_HEADER].fill(0xEE);
    let mut demuxer = open(&data);
    assert_eq!(demuxer.next_packet().unwrap().unwrap().pts, Some(0));
    demuxer.next_packet().unwrap_err();
    let behind = demuxer.next_packet().unwrap().unwrap();
    assert_eq!((behind.pts, demuxer.is_last_damaged), (Some(2), true));
    let key = demuxer.next_packet().unwrap().unwrap();
    assert!(key.key && !demuxer.is_last_damaged);
    // the last one of these is a key frame
    demuxer.seek(TRACK_ID, 4).unwrap();
    assert_eq!(demuxer.next_packet().unwrap().unwrap().pts, Some(3));
}

#[test]
fn a_file_that_ends_early_has_one_error() {
    let data = file();
    let cut = &data[..data.len() - 5];
    let last = (HEADER + 5 * STEP) as u64;
    let expected = [Ok(0), Ok(1), Ok(2), Ok(3), Ok(4), Err(last)];
    assert_eq!(read(&mut open(cut)), expected);
}

#[test]
fn healthy_files_have_no_errors() {
    let data = file();
    let mut demuxer = open(&data);
    assert_eq!(read(&mut demuxer), (0..FRAMES as i64).map(Ok).collect::<Vec<_>>());
    assert!(demuxer.structure_errors().is_empty());
}

#[test]
fn the_frames_replace_a_damaged_header() {
    let healthy = file();
    let of = |place: usize, bytes: &[u8]| {
        let mut data = healthy.clone();
        data[place..place + bytes.len()].copy_from_slice(bytes);
        let demuxer = open(&data);
        (demuxer.header, demuxer.structure_errors().len())
    };
    let whole = open(&healthy).header;
    assert_eq!(whole.time_base, TimeBase::new(1, 30));
    assert_eq!(of(6, &[0xFF, 0xFF]), (whole, 1));
    assert_eq!(of(8, &[0]), (whole, 1));
    assert_eq!(of(8, b"ABCD"), (whole, 0));
    let guessed = Header {
        time_base: TimeBase::new(1, 25),
        ..whole
    };
    assert_eq!(of(16, &[0; 4]), (guessed, 1));
}

#[cfg(feature = "repair")]
#[test]
fn a_file_without_its_signature_is_found() {
    let healthy = file();
    let recover =
        |data: &[u8]| IvfDemuxer::recover(data, Limits::default(), &Cancel::default()).map(|demuxer| demuxer.header);
    let whole = open(&healthy).header;
    let mut data = healthy.clone();
    data[0] = 0;
    assert_eq!(recover(&data), Some(whole));
    assert_eq!(whole.to_bytes(&data)[..24], healthy[..24]);
    data[..HEADER].fill(0xEE);
    let header = recover(&data).unwrap();
    assert_eq!((header.codec, header.width, header.height), (whole.codec, 16, 8));
    assert_eq!(header.time_base, TimeBase::new(1, 25));
    assert_eq!(recover(&[0; 500]), None);
}
