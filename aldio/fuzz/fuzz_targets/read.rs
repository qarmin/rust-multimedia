//! Reads all packets of any container, goes to other places and reads again, then plays the file.
#![no_main]

use aldio::{AudioReader, ReaderOptions, containers};
use libfuzzer_sys::fuzz_target;

const PLACES: usize = 8;

fuzz_target!(|data: &[u8]| {
    let control = aldio_fuzz::control();
    let Ok(mut demuxer) = containers::open(data, &control) else {
        return;
    };
    let mut tracks = demuxer.tracks().to_vec();
    assert!(!tracks.is_empty());
    let mut last_times = vec![i64::MIN; tracks.len()];
    // every call makes progress, so there cannot be many more results than bytes
    let most = data.len() * 8 + 1000;
    let mut count = 0;
    let mut places = vec![(tracks[0].id, i64::MIN), (tracks[0].id, 0), (tracks[0].id, i64::MAX)];
    loop {
        count += 1;
        assert!(count < most, "the demuxer does not come to an end");
        match demuxer.next_packet() {
            Ok(Some(packet)) => {
                let index = tracks.iter().position(|track| track.id == packet.track);
                let index = index.expect("a packet of a track that is not listed");
                if let Some(track) = packet.new_track {
                    if track.time_base != tracks[index].time_base {
                        // Times count in other units from here on.
                        last_times[index] = i64::MIN;
                    }
                    tracks[index] = *track;
                }
                assert!(tracks[index].sample_rate > 0);
                if let Some(time) = packet.time {
                    // The delay at the start of a link in a chain lies under the end of the one before it.
                    let played = time.saturating_add(packet.trim.start.into());
                    assert!(played >= last_times[index], "time goes back");
                    last_times[index] = played;
                    if places.len() < PLACES {
                        places.push((packet.track, time));
                    }
                }
            }
            Ok(None) => break,
            Err(error) => drop(error.to_string()),
        }
    }
    for (track, time) in places {
        if demuxer.seek(track, time).is_ok()
            && matches!(demuxer.next_packet(), Ok(Some(packet)) if packet.time.is_none())
        {
            panic!("a packet without time after going to {time}");
        }
    }
    drop(demuxer);

    let options = ReaderOptions {
        control,
        conceal: data.len() % 2 == 1,
        ..ReaderOptions::default()
    };
    let Ok(mut reader) = AudioReader::new(data, &options) else {
        return;
    };
    let mut position = 0;
    let mut sample_rate = None;
    while let Ok(Some(block)) = reader.next_block() {
        assert!(!block.samples.is_empty());
        if sample_rate.replace(block.spec.sample_rate) != Some(block.spec.sample_rate) && position > 0 {
            // Positions count at the new rate from here on.
            position = block.position;
        }
        assert_eq!(block.position, position, "sound is missing or twice");
        position += block.samples.len() as u64 / u64::from(block.spec.channels.count());
    }
    for sample in [position / 2, 0] {
        // places behind the end that the file claims are the end
        let sample = sample.min(reader.track().samples.unwrap_or(u64::MAX));
        let old_rate = u64::from(reader.track().sample_rate);
        if reader.seek(sample).is_ok()
            && let Ok(Some(block)) = reader.next_block()
        {
            let place = block.position;
            // That of a damaged frame may be another one, which does not change how positions count.
            let new_rate = reader.track().sample_rate;
            // The place may lie in a part of the file with another rate, where positions count in other units.
            let wanted = u128::from(sample) * u128::from(new_rate) / u128::from(old_rate);
            assert!(u128::from(place) >= wanted, "{place} is in front of {wanted}");
        }
    }
});
