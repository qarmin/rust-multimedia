//! Reads all packets of any container, seeks around and reads again.
#![no_main]

use libfuzzer_sys::fuzz_target;
use vidia::{Limits, containers};

fuzz_target!(|data: &[u8]| {
    let limits = Limits {
        max_packet_bytes: 1 << 24,
        ..Limits::default()
    };
    let Ok(mut demuxer) = containers::open(data, limits, &vidia::Cancel::default()) else {
        return;
    };
    demuxer.verify_checksums(true);
    let tracks: Vec<_> = demuxer.info().tracks.iter().map(|track| track.id).collect();
    // every call makes progress, so there cannot be many more results than bytes
    let most = data.len() * 8 + 1000;
    let mut count = 0;
    let mut times = Vec::new();
    loop {
        count += 1;
        assert!(count < most, "the demuxer does not come to an end");
        match demuxer.next_packet() {
            Ok(Some(packet)) => {
                assert!(tracks.contains(&packet.track));
                times.extend(packet.pts.filter(|_| times.len() < 8));
            }
            Ok(None) => break,
            Err(error) => drop(error.to_string()),
        }
    }
    for &track in tracks.iter().take(3) {
        for &time in times.iter().chain(&[i64::MIN, 0, i64::MAX]) {
            if demuxer.seek(track, time).is_ok() {
                drop(demuxer.next_packet());
            }
        }
    }
});
