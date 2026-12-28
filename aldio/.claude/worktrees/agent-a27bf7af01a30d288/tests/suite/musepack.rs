//! Musepack: lengths, seeking and damage of both versions, and the noise that every decoder makes in its own way.

use aldio::{
    AudioReader, Control, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers, decode, probe,
};

use crate::samples::{MUSEPACK, MUSEPACK_NOISE, Sample, samples};

const FRAME_SAMPLES: u64 = 1152;
/// Of the filters; so many samples are decoded before the first one of the sound.
const DELAY: i64 = 481;
/// Silence in front of the sound of `version_8.mpc`, which is not played either.
const SILENCE: i64 = 1500;
const FILES: [&str; 2] = ["version_7.mpc", "version_8.mpc"];
/// Behind the magic: two letters, the length and the checksum of the description.
const DESCRIPTION: std::ops::Range<usize> = 7..18;

fn sample(name: &str) -> Sample {
    let found = samples(MUSEPACK).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}"))
}

fn data_of(name: &str) -> Vec<u8> {
    sample(name).data
}

fn verdict(data: &[u8]) -> Verdict {
    check(data, &CheckOptions::default()).unwrap().verdict
}

fn sound(data: &[u8]) -> Vec<f32> {
    decode(data, &ReaderOptions::default()).unwrap().samples
}

/// Time and length without what is not to be played, and the length of the data.
fn packets(data: &[u8]) -> Vec<(i64, u64, usize)> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        let samples = packet.duration.unwrap() - u64::from(packet.trim.start) - u64::from(packet.trim.end);
        packets.push((packet.time.unwrap(), samples, packet.data.len()));
    }
    packets
}

#[test]
fn the_length_is_that_of_all_packets() {
    let expected = [
        (-DELAY, 8 * FRAME_SAMPLES + 1000, 10),
        (-DELAY - SILENCE, 10 * FRAME_SAMPLES + 900 - (DELAY + SILENCE) as u64, 3),
    ];
    for (name, (start, samples, count)) in FILES.into_iter().zip(expected) {
        let data = data_of(name);
        let info = probe(&*data, &Control::default()).unwrap();
        assert_eq!(info.format.to_string(), "mpc");
        assert_eq!(info.tracks[0].samples, Some(samples), "{name}");
        let packets = packets(&data);
        assert_eq!((packets[0].0, packets.len()), (start, count), "{name}");
        assert_eq!(packets.iter().map(|packet| packet.1).sum::<u64>(), samples, "{name}");
        assert_eq!(verdict(&data), Verdict::Intact);
    }
}

#[test]
fn a_seek_leads_to_the_packet_of_its_time() {
    for name in FILES {
        let data = data_of(name);
        let packets = packets(&data);
        let mut demuxer = containers::open(&*data, &Control::default()).unwrap();
        for time in (0..12_000).step_by(1000).chain((0..10_000).rev().step_by(777)) {
            demuxer.seek(0, time).unwrap();
            let expected = packets.iter().rev().find(|packet| packet.0 <= time).unwrap();
            let packet = demuxer.next_packet().unwrap().unwrap();
            assert_eq!(
                (packet.time.unwrap(), packet.data.len()),
                (expected.0, expected.2),
                "{name}"
            );
        }
    }
}

#[test]
fn missing_parts_are_found() {
    for name in FILES {
        let data = data_of(name);
        // The last word of version 7 may be filled up with zeros only.
        for end in (30..data.len() - 5).step_by(13) {
            assert_eq!(verdict(&data[..end]), Verdict::Damaged, "{name} up to {end}");
        }
    }
}

#[test]
fn a_wrong_description_is_found_by_its_checksum() {
    let data = data_of("version_8.mpc");
    for position in DESCRIPTION {
        let mut damaged = data.clone();
        damaged[position] ^= 1;
        assert_ne!(verdict(&damaged), Verdict::Intact, "byte {position}");
        // Another version is unsupported.
        assert!(
            verdict(&damaged) == Verdict::Damaged || position == 11,
            "byte {position}"
        );
    }
}

#[test]
fn a_lost_packet_is_found() {
    let data = data_of("version_8.mpc");
    let mut demuxer = containers::open(&*data, &Control::default()).unwrap();
    demuxer.next_packet().unwrap();
    let starts: Vec<_> = (0..2)
        .map(|_| demuxer.next_packet().unwrap().unwrap().offset as usize)
        .collect();
    let mut shorter = data.clone();
    shorter.drain(starts[0]..starts[1]);
    assert_eq!(verdict(&shorter), Verdict::Damaged);
}

/// There are no checksums, but mostly the frame no longer ends where it should.
#[test]
fn wrong_bytes_are_often_found() {
    const STEP: usize = 37;
    const DAMAGED_BYTES: usize = 16;
    const LEAST: f64 = 0.4;
    for name in FILES {
        let data = data_of(name);
        let places: Vec<_> = (60..data.len() - 40).step_by(STEP).collect();
        let found = places.iter().filter(|&&place| {
            let mut damaged = data.clone();
            damaged[place..place + DAMAGED_BYTES]
                .iter_mut()
                .for_each(|byte| *byte ^= 0x5a);
            verdict(&damaged) == Verdict::Damaged
        });
        let part = found.count() as f64 / places.len() as f64;
        assert!(part > LEAST, "{name}: {part}");
    }
}

fn mean_square(values: impl ExactSizeIterator<Item = f32>) -> f64 {
    let count = values.len() as f64;
    values.map(|value| f64::from(value).powi(2)).sum::<f64>() / count
}

#[test]
fn noise_has_the_loudness_of_its_bands() {
    /// Bands with noise in `scripts/musepack.py`.
    const NOISY_BANDS: f64 = 8.0;
    /// Level of all of them, 20 steps below 1.2, as the factor of a sample.
    const FACTOR: f64 = 0.031_050_1;
    /// Mean square of the sum of four random bytes, whose range is spread over that of -1 to 1 times the root of 3.
    const MEAN_SQUARE: f64 = 4.0 * 65_535.0 / 12.0 * 3.0 / (510.0 * 510.0);
    let expected = NOISY_BANDS * MEAN_SQUARE * FACTOR.powi(2);
    for sample in samples(MUSEPACK_NOISE) {
        assert_eq!(verdict(&sample.data), Verdict::Intact);
        let (found, without) = (sound(&sample.data), sound(&sample.expected_sound()));
        assert_eq!(found.len(), without.len());
        let ratio = mean_square(found.iter().zip(&without).map(|(a, b)| a - b)) / expected;
        assert!((0.9..1.1).contains(&ratio), "{}: {ratio}", sample.name);
    }
}

#[test]
fn noise_does_not_depend_on_seeking() {
    for sample in samples(MUSEPACK_NOISE) {
        let whole = sound(&sample.data);
        let mut reader = AudioReader::new(sample.data.as_slice(), &ReaderOptions::default()).unwrap();
        for target in [7000, 0, 3000] {
            reader.seek(target).unwrap();
            let mut rest = Vec::new();
            while let Some(block) = reader.next_block().unwrap() {
                rest.extend_from_slice(block.samples);
            }
            assert!(
                rest == whole[target as usize * 2..],
                "{}: seek to {target}",
                sample.name
            );
        }
    }
}
