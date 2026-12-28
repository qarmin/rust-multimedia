use std::fs;

use super::*;
use crate::{
    containers,
    limits::{Cancel, Limits},
};

#[test]
fn the_end_of_a_sequence_is_found() {
    assert!(ends_sequence(&[0, 0, 1, 2, 1, 9, 0, 0, 1, 0x48, 1]));
    assert!(ends_sequence(&[0, 0, 1, 0x4A, 1]));
    assert!(!ends_sequence(&[0, 0, 1, 0x02, 1]));
    assert!(!ends_sequence(&[0x48, 1]));
}

/// Whether the places of the pictures and the times that the container tells rise together; `None` without places.
fn agrees(data: &[u8]) -> Option<bool> {
    let mut demuxer = containers::open(data, Limits::default(), &Cancel::default()).ok()?;
    let track = demuxer
        .info()
        .tracks
        .iter()
        .find(|track| track.video().is_some())?
        .clone();
    let mut order = Order::new(&track);
    let mut pictures = Vec::new();
    while let Ok(Some(packet)) = demuxer.next_packet() {
        if packet.track == track.id {
            pictures.push((order.place(&packet)?, packet.pts?));
        }
    }
    pictures.sort_by_key(|&(place, _)| place);
    Some(!pictures.is_empty() && pictures.is_sorted_by(|a, b| a.0 < b.0 && a.1 < b.1))
}

#[test]
fn places_rise_with_the_times() {
    let corpus = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus");
    let mut found = 0;
    for folder in ["h264", "hevc", "mkv", "mp4", "mpegts", "flv"] {
        for file in fs::read_dir(format!("{corpus}/{folder}")).unwrap() {
            let path = file.unwrap().path();
            if !path.is_file() {
                continue;
            }
            if let Some(agrees) = agrees(&fs::read(&path).unwrap()) {
                assert!(agrees, "{}", path.display());
                found += 1;
            }
        }
    }
    assert!(found > 20, "only {found} files");
}

#[test]
fn the_count_starts_anew_without_a_key_picture() {
    const BITS: u32 = 4;
    let mut stream = Stream::new(VideoCodec::H264);
    let mut place = |low, starts_at| {
        let place = stream.place_of(Slice {
            restarts: false,
            starts_at,
            is_reference: true,
            count: Some((low, BITS)),
            in_cycle: None,
            field: None,
            scanning: None,
            has_only_frames: true,
            fields_shown: None,
            identity: Identity::default(),
        });
        (place.sequence, place.count)
    };
    assert_eq!(place(6, None), (0, 6));
    assert_eq!(place(12, None), (0, 12));
    // its own count is of no meaning to the pictures behind it
    assert_eq!(place(2, Some(0)), (1, 0));
    assert_eq!(place(4, None), (1, 4));
    assert_eq!(place(14, None), (1, -2));
}
