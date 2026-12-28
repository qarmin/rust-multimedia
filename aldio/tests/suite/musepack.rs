//! Musepack: lengths, seeking and damage of both versions, and the noise that every decoder makes in its own way.

use std::{io::Cursor, time::Duration};

use aldio::{
    AudioReader, Control, ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers,
    cut::{CutOptions, cut},
    decode, probe,
    repair::{ChangeKind, DamagedSound, Outcome, RepairOptions, repair},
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

#[test]
fn gains_of_the_header_are_shown_like_those_of_tags() {
    use aldio::tags::{TagFormat, TagKey, TagOptions, read};
    // The gain is in the upper half of a word of version 7, whose lowest byte comes first.
    let mut old = data_of("version_7.mpc");
    old[14..16].copy_from_slice(&(-650_i16).to_le_bytes());
    old[12..14].copy_from_slice(&16384_u16.to_le_bytes());
    let mut new = data_of("version_8.mpc");
    let place = new.windows(4).position(|bytes| bytes == b"RG\x0c\x01").unwrap() + 4;
    new[place..place + 2].copy_from_slice(&0x4e8f_u16.to_be_bytes());
    let gain = TagKey::Custom("replaygain_track_gain".to_owned());
    let peak = TagKey::Custom("replaygain_track_peak".to_owned());
    for (data, expected_gain, expected_peak) in [(old, "-6.50 dB", Some("0.500000")), (new, "-13.74 dB", None)] {
        assert_eq!(verdict(&data), Verdict::Intact);
        let tags = read(&*data, &TagOptions::default()).unwrap();
        assert_eq!(tags.list.last().unwrap().format, TagFormat::Musepack);
        assert_eq!(tags.get(&gain), Some(expected_gain));
        assert_eq!(tags.get(&peak), expected_peak);
    }
}

#[test]
fn new_gains_go_into_the_header_as_well() {
    use aldio::tags::{TagEdit, TagFormat, TagKey, TagOptions, plan, read};
    let key = |name: &str| TagKey::Custom(name.to_owned());
    let edit = TagEdit::default()
        .set(key("REPLAYGAIN_TRACK_GAIN"), "-3.50 dB")
        .set(key("REPLAYGAIN_ALBUM_PEAK"), "0.500000");
    for name in ["version_7.mpc", "version_8.mpc"] {
        let data = data_of(name);
        let written = |data: &[u8], edit: &TagEdit| {
            let mut out = Cursor::new(Vec::new());
            let plan = plan(data, edit, &Control::default()).unwrap();
            plan.write(data, &mut out, &Control::default()).unwrap();
            out.into_inner()
        };
        let header = |data: &[u8], name: &str| {
            let tags = read(data, &TagOptions::default()).unwrap();
            let tag = tags.list.into_iter().find(|tag| tag.format == TagFormat::Musepack)?;
            tag.fields
                .into_iter()
                .find(|field| field.name == name)
                .map(|field| field.value)
        };
        let new = written(&data, &edit);
        assert_eq!(verdict(&new), Verdict::Intact, "{name}");
        assert_eq!(
            header(&new, "REPLAYGAIN_TRACK_GAIN").as_deref(),
            Some("-3.50 dB"),
            "{name}"
        );
        let peak: f64 = header(&new, "REPLAYGAIN_ALBUM_PEAK").unwrap().parse().unwrap();
        assert!((peak - 0.5).abs() < 1e-3, "{name}: {peak}");
        let clear = TagEdit {
            is_clear: true,
            ..TagEdit::default()
        };
        assert_eq!(header(&written(&new, &clear), "REPLAYGAIN_TRACK_GAIN"), None, "{name}");
    }
}

fn channels_of(data: &[u8]) -> usize {
    usize::from(probe(data, &Control::default()).unwrap().tracks[0].channels.count())
}

#[test]
fn version_8_is_cut_at_any_sample() {
    for name in ["version_8.mpc", "version_8_mono.mpc"] {
        let data = data_of(name);
        let (whole, channels) = (sound(&data), channels_of(&data));
        let all = whole.len() / channels;
        let rate = f64::from(probe(&*data, &Control::default()).unwrap().tracks[0].sample_rate);
        for (start, end) in [
            (0, all),
            (0, 1),
            (1, all),
            (3108, 3109),
            (4000, 4600),
            (5000, 9000),
            (all - 1, all),
        ] {
            let options = CutOptions {
                start: Duration::from_secs_f64(start as f64 / rate),
                end: Some(Duration::from_secs_f64(end as f64 / rate)),
                ..CutOptions::default()
            };
            let mut file = Cursor::new(Vec::new());
            let part = cut(&*data, &mut file, &options).unwrap();
            let file = file.into_inner();
            assert_eq!((part.start, part.end), (start as u64, end as u64), "{name}");
            assert!(part.is_exact());
            assert_eq!(verdict(&file), Verdict::Intact, "{name} from {start} to {end}");
            let found = sound(&file);
            let expected = &whole[start * channels..end * channels];
            assert_eq!(found.len(), expected.len(), "{name} from {start} to {end}");
            let is_near = |(a, b): (&f32, &f32)| (a - b).abs() < 1e-4;
            assert!(found.iter().zip(expected).all(is_near), "{name} from {start} to {end}");
        }
    }
}

/// Name, start and content of all packets of version 8.
fn all_packets(data: &[u8]) -> Vec<([u8; 2], usize, &[u8])> {
    let mut packets = Vec::new();
    let mut start = 4;
    while start < data.len() {
        let (len, header_bytes) = number(&data[start + 2..]);
        let content = &data[start + 2 + header_bytes..start + len];
        packets.push(([data[start], data[start + 1]], start, content));
        if data[start..].starts_with(b"SE") {
            break;
        }
        start += len;
    }
    packets
}

/// A number with 7 bits in each byte and how many bytes it has.
fn number(data: &[u8]) -> (usize, usize) {
    let bytes = 1 + data.iter().position(|&byte| byte < 0x80).unwrap();
    let value = data[..bytes]
        .iter()
        .fold(0, |value, &byte| value << 7 | usize::from(byte & 0x7f));
    (value, bytes)
}

#[test]
fn new_files_have_a_table_for_seeking() {
    let data = data_of("version_8.mpc");
    let mut cut_out = Cursor::new(Vec::new());
    cut(&*data, &mut cut_out, &CutOptions::default()).unwrap();
    let mut damaged = data;
    damaged[DESCRIPTION.start + 6] ^= 0x10;
    let (repaired, _) = repaired(&damaged, &RepairOptions::default());
    for file in [cut_out.into_inner(), repaired] {
        let packets = all_packets(&file);
        let find = |name: &[u8; 2]| *packets.iter().find(|packet| packet.0 == *name).unwrap();
        let ((_, pointer, distance), (_, table, content), (_, sound, _)) = (find(b"SO"), find(b"ST"), find(b"AP"));
        assert!(pointer < sound && sound < table);
        assert_eq!(pointer + number(distance).0, table);
        // Three packets of 4 frames: only the first one, 2 to the power of 5 packets apart.
        assert_eq!(content[0], 1);
        assert_eq!(content[1] >> 4, 5);
        let first: Vec<u8> = content[1..]
            .windows(2)
            .map(|pair| pair[0] << 4 | pair[1] >> 4)
            .collect();
        assert_eq!(number(&first).0, sound);
    }
}

fn repaired(data: &[u8], options: &RepairOptions) -> (Vec<u8>, Vec<ChangeKind>) {
    let mut file = Cursor::new(Vec::new());
    let report = repair(data, &mut file, options).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired);
    let kinds = report.changes.listed().iter().map(|change| change.kind).collect();
    (file.into_inner(), kinds)
}

#[test]
fn damaged_packets_of_version_8_become_silent() {
    let data = data_of("version_8.mpc");
    let whole = sound(&data);
    let mut demuxer = containers::open(&*data, &Control::default()).unwrap();
    demuxer.next_packet().unwrap();
    let packet = demuxer.next_packet().unwrap().unwrap();
    let (start, end) = (packet.offset as usize, packet.offset as usize + packet.data.len());
    drop(packet);
    // The header of the packet is gone, so its place is only known by the packets around it.
    let mut without_header = data.clone();
    without_header[start - 3..start].fill(0xff);
    // Its content is, which the header still tells the length of.
    let mut without_content = data.clone();
    without_content[start..end].fill(0xff);
    let mut without_both = data.clone();
    without_both.drain(start - 1..end - 1);
    for (what, damaged) in [
        ("header", without_header),
        ("content", without_content),
        ("both", without_both),
    ] {
        assert_eq!(verdict(&damaged), Verdict::Damaged, "{what}");
        let (file, kinds) = repaired(&damaged, &RepairOptions::default());
        assert_eq!(kinds, [ChangeKind::Silenced], "{what}");
        let found = sound(&file);
        assert_eq!(found.len(), whole.len(), "{what}");
        // The last frames are far from the silence.
        let tail = whole.len() - 1000;
        assert!(found[tail..] == whole[tail..], "{what}");
        let options = RepairOptions {
            damaged_sound: DamagedSound::Remove,
            ..RepairOptions::default()
        };
        let (file, kinds) = repaired(&damaged, &options);
        assert_eq!(kinds, [ChangeKind::Removed], "{what}");
        assert_eq!(
            sound(&file).len(),
            whole.len() - 2 * 4 * FRAME_SAMPLES as usize,
            "{what}"
        );
    }
}

#[test]
fn other_damage_of_version_8_is_repaired() {
    let data = data_of("version_8.mpc");
    let mut damaged = data.clone();
    damaged[DESCRIPTION.start + 6] ^= 0x10;
    let (file, kinds) = repaired(&damaged, &RepairOptions::default());
    assert_eq!(kinds, [ChangeKind::ByteCorrected]);
    assert_eq!(sound(&file), sound(&data));
    // A file that ends too early is not filled up.
    let (file, kinds) = repaired(&data[..data.len() * 2 / 3], &RepairOptions::default());
    assert_eq!(kinds, [ChangeKind::Removed]);
    let (found, whole) = (sound(&file), sound(&data));
    assert!(!found.is_empty() && found.len() < whole.len());
    assert_eq!(found[..found.len() - 1000], whole[..found.len() - 1000]);
}

#[test]
fn version_7_is_cut_at_the_start_of_a_frame() {
    for name in ["version_7.mpc", "version_7_fast_seek.mpc"] {
        let data = data_of(name);
        let whole = sound(&data);
        let all = whole.len() as u64 / 2;
        let rate = f64::from(probe(&*data, &Control::default()).unwrap().tracks[0].sample_rate);
        for (start, end) in [
            (0, all),
            (0, 1),
            (1, all),
            (1151, 1153),
            (3000, 5279),
            (4608, 6000),
            (all - 1, all),
        ] {
            let options = CutOptions {
                start: Duration::from_secs_f64(start as f64 / rate),
                end: Some(Duration::from_secs_f64(end as f64 / rate)),
                ..CutOptions::default()
            };
            let mut file = Cursor::new(Vec::new());
            let part = cut(&*data, &mut file, &options).unwrap();
            let file = file.into_inner();
            let what = format!("{name} from {start} to {end}");
            assert_eq!((part.start, part.end), (start - start % FRAME_SAMPLES, end), "{what}");
            assert_eq!(verdict(&file), Verdict::Intact, "{what}");
            let found = sound(&file);
            assert_eq!(found.len() as u64, part.samples() * 2, "{what}");
            let expected = &whole[part.start as usize * 2..end as usize * 2];
            let settled = part.unsettled as usize * 2;
            let is_near = |(a, b): (&f32, &f32)| (a - b).abs() < 1e-4;
            assert!(found.iter().zip(expected).skip(settled).all(is_near), "{what}");
        }
    }
}

#[test]
fn damaged_frames_of_version_7_become_silent() {
    /// All levels are written out again in every 16th frame.
    const FRESH_FRAME: usize = 16;
    let data = data_of("version_7_fast_seek.mpc");
    let whole = sound(&data);
    let mut demuxer = containers::open(&*data, &Control::default()).unwrap();
    for _ in 0..4 {
        demuxer.next_packet().unwrap();
    }
    let packet = demuxer.next_packet().unwrap().unwrap();
    // The words with the length and with the start of the next frame stay.
    let inside = packet.offset as usize + 8..packet.offset as usize + packet.data.len() / 4 * 4 - 4;
    assert!(inside.len() >= 8, "{inside:?}");
    drop(packet);
    let mut without_content = data.clone();
    without_content[inside.clone()].fill(0xff);
    let mut shorter = data.clone();
    shorter.drain(inside.start..inside.start + 4);
    // The words behind it no longer begin at every fourth byte.
    let mut moved = data.clone();
    moved.drain(inside.start..inside.start + 5);
    for (what, damaged) in [("content", without_content), ("word", shorter), ("bytes", moved)] {
        assert_eq!(verdict(&damaged), Verdict::Damaged, "{what}");
        let (file, kinds) = repaired(&damaged, &RepairOptions::default());
        assert_eq!(kinds, [ChangeKind::Silenced], "{what}");
        let found = sound(&file);
        assert_eq!(found.len(), whole.len(), "{what}");
        let before = 3 * FRAME_SAMPLES as usize * 2;
        assert!(found[..before] == whole[..before], "{what}");
        let fresh = (FRESH_FRAME + 1) * FRAME_SAMPLES as usize * 2;
        assert!(found[fresh..] == whole[fresh..], "{what}");
        let options = RepairOptions {
            damaged_sound: DamagedSound::Remove,
            ..RepairOptions::default()
        };
        let (file, kinds) = repaired(&damaged, &options);
        assert_eq!(kinds, [ChangeKind::Removed], "{what}");
        let expected = whole.len() - 2 * FRAME_SAMPLES as usize;
        assert_eq!(sound(&file).len(), expected, "{what}");
    }
}

#[test]
fn version_7_that_ends_too_early_is_repaired() {
    for name in ["version_7.mpc", "version_7_fast_seek.mpc"] {
        let data = data_of(name);
        let (file, kinds) = repaired(&data[..data.len() * 2 / 3], &RepairOptions::default());
        assert_eq!(kinds, [ChangeKind::Removed], "{name}");
        let (found, whole) = (sound(&file), sound(&data));
        assert!(!found.is_empty() && found.len() < whole.len(), "{name}");
        assert!(found[..] == whole[..found.len()], "{name}");
    }
}
