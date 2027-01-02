//! New files made from damaged ones: no damage is left, and everything that was good sounds the same.

use std::io::Cursor;

use audia::{
    Control,
    check::Verdict,
    containers,
    repair::{ChangeKind, DamagedSound, Outcome, Repair, RepairOptions, repair, repair_file},
};

use crate::{
    flac_damage::{FRAME_VALUES, decoded, intact},
    samples::{LOSSLESS, LOSSY, UNFINISHED, samples},
};

fn repaired(file: &[u8], options: &RepairOptions) -> (Vec<u8>, Repair) {
    let mut out = Cursor::new(Vec::new());
    let report = repair(file, &mut out, options).unwrap();
    (out.into_inner(), report)
}

fn with(damaged_sound: DamagedSound) -> RepairOptions {
    RepairOptions {
        damaged_sound,
        ..RepairOptions::default()
    }
}

fn kinds(report: &Repair) -> Vec<ChangeKind> {
    report.changes.listed().iter().map(|change| change.kind).collect()
}

/// A FLAC file whose third frame has a wrong byte and whose fifth one is missing.
fn damaged() -> (Vec<u8>, Vec<i32>) {
    let intact = intact();
    let mut file = intact.file;
    file[intact.frames[2].start + 40] ^= 0x10;
    file.drain(intact.frames[4].clone());
    (file, intact.samples)
}

#[test]
fn intact_files_are_left_alone() {
    for sample in LOSSLESS.into_iter().chain(LOSSY).flat_map(samples) {
        if sample.number("problems") == 0 && sample.name != UNFINISHED {
            let (file, report) = repaired(&sample.data, &RepairOptions::default());
            assert_eq!(report.outcome, Outcome::Intact, "{}", sample.name);
            assert!(file.is_empty());
        }
    }
}

#[test]
fn unknown_files_are_left_alone() {
    for sample in samples("unsupported") {
        let (file, report) = repaired(&sample.data, &RepairOptions::default());
        assert!(matches!(report.outcome, Outcome::Unsupported(_)), "{}", sample.name);
        assert!(file.is_empty());
    }
    let (_, report) = repaired(b"some text", &RepairOptions::default());
    assert!(matches!(report.outcome, Outcome::Unsupported(_)));
    let (_, report) = repaired(&[0; 5000], &RepairOptions::default());
    assert!(matches!(report.outcome, Outcome::Unrecoverable(_)));
}

const JUNK: [u8; 4096] = [0x5a; 4096];

#[test]
fn a_file_behind_foreign_bytes_is_taken_out() {
    let mut count = 0;
    for sample in ["wav", "aiff", "vorbis", "opus", "mp4", "matroska"]
        .into_iter()
        .flat_map(samples)
    {
        if sample.number("problems") > 0 || sample.name == UNFINISHED {
            continue;
        }
        count += 1;
        let (file, report) = repaired(&[&JUNK, &sample.data[..]].concat(), &RepairOptions::default());
        assert_eq!(report.outcome, Outcome::Repaired, "{}", sample.name);
        assert_eq!(kinds(&report), [ChangeKind::ForeignBytesRemoved], "{}", sample.name);
        assert!(file == sample.data, "{}", sample.name);
    }
    assert!(count > 20, "{count} files");
}

#[test]
fn a_file_in_an_archive_is_left_there() {
    for sample in ["wav", "aiff", "vorbis", "opus", "mp4"].into_iter().flat_map(samples) {
        let archive = [b"PK\x03\x04", &JUNK[..], &sample.data].concat();
        let (_, report) = repaired(&archive, &RepairOptions::default());
        assert!(matches!(report.outcome, Outcome::Unsupported(_)), "{}", sample.name);
    }
}

#[test]
fn a_damaged_file_behind_foreign_bytes_is_repaired() {
    let sample = samples("wav").into_iter().find(|sample| sample.number("problems") > 0);
    let sample = sample.unwrap();
    let (expected, _) = repaired(&sample.data, &RepairOptions::default());
    let (file, report) = repaired(&[&JUNK, &sample.data[..]].concat(), &RepairOptions::default());
    assert_eq!(report.outcome, Outcome::Repaired);
    assert_eq!(
        kinds(&report),
        [ChangeKind::ForeignBytesRemoved, ChangeKind::SizesCorrected]
    );
    assert!(file == expected);
}

#[test]
fn an_mp4_with_a_destroyed_start_keeps_its_sound() {
    const DESTROYED: usize = 32;
    let mut count = 0;
    for sample in ["mp4", "m4a"].into_iter().flat_map(samples) {
        let tables = sample.data.windows(4).position(|bytes| bytes == b"moov").unwrap_or(0);
        let sound = sample.data.windows(4).position(|bytes| bytes == b"mdat");
        if sample.number("problems") > 0 || sound.is_none_or(|sound| sound > tables || sound < DESTROYED) {
            continue;
        }
        let mut damaged = sample.data.clone();
        damaged[..DESTROYED].copy_from_slice(&JUNK[..DESTROYED]);
        let (file, report) = repaired(&damaged, &RepairOptions::default());
        if report.outcome == Outcome::Repaired {
            count += 1;
            assert_eq!(decoded(&file).0, decoded(&sample.data).0, "{}", sample.name);
        }
    }
    assert!(count > 0);
}

#[test]
fn files_get_the_right_sizes() {
    let mut count = 0;
    for sample in ["wav", "aiff", "au"].into_iter().flat_map(samples) {
        if sample.number("problems") > 0 {
            count += 1;
            let (file, report) = repaired(&sample.data, &RepairOptions::default());
            assert_eq!(report.outcome, Outcome::Repaired, "{}", sample.name);
            assert_eq!(kinds(&report), [ChangeKind::SizesCorrected]);
            assert_eq!(decoded(&file).0, decoded(&sample.data).0, "{}", sample.name);
        }
    }
    assert_eq!(count, 7);
}

#[test]
fn a_damaged_block_of_adpcm_becomes_silent() {
    /// Behind the headers that ffmpeg writes, inside of the second block.
    const SECOND_BLOCK: usize = 90 + 256;
    const BLOCK_SAMPLES: usize = 500;
    let sample = samples("adpcm")
        .into_iter()
        .find(|sample| sample.name == "ms_mono.wav")
        .unwrap();
    let mut data = sample.data.clone();
    data[SECOND_BLOCK] = 0xff;
    data.extend(*b"note\x02\0\0\0ab");
    let (file, report) = repaired(&data, &RepairOptions::default());
    assert_eq!(report.outcome, Outcome::Repaired);
    assert_eq!(kinds(&report), [ChangeKind::Silenced]);
    assert!(file.ends_with(b"ab") && file.len() == data.len());
    let mut expected = decoded(&sample.data).0;
    expected[BLOCK_SAMPLES..2 * BLOCK_SAMPLES].fill(0);
    assert_eq!(decoded(&file).0, expected);
}

#[test]
fn a_damaged_packet_in_matroska_becomes_silent() {
    let sample = samples("matroska")
        .into_iter()
        .find(|sample| sample.name == "alac.mka")
        .unwrap();
    let mut data = sample.data;
    let middle = data.len() / 2;
    data[middle..middle + 40].fill(0xff);
    let (file, report) = repaired(&data, &RepairOptions::default());
    assert_eq!(report.outcome, Outcome::Repaired);
    assert_eq!(kinds(&report), [ChangeKind::Silenced, ChangeKind::ChecksumsCorrected]);
    assert_eq!(decoded(&file).0, decoded(&data).0);
}

#[test]
fn a_cut_wav_file_ends_with_a_whole_block() {
    let sample = samples("wav")
        .into_iter()
        .find(|sample| sample.name == "s24_stereo_96000.wav")
        .unwrap();
    let cut = &sample.data[..sample.data.len() - 4];
    let (file, report) = repaired(cut, &RepairOptions::default());
    assert_eq!(report.outcome, Outcome::Repaired);
    assert_eq!(file.len(), sample.data.len() - 6);
}

#[test]
fn damaged_flac_frames_become_silence() {
    let (file, mut samples) = damaged();
    let (new, report) = repaired(&file, &RepairOptions::default());
    assert_eq!(report.outcome, Outcome::Repaired);
    assert_eq!(report.after.as_ref().unwrap().verdict, Verdict::Intact);
    assert_eq!(
        kinds(&report),
        [
            ChangeKind::DescriptionRewritten,
            ChangeKind::Silenced,
            ChangeKind::Silenced
        ]
    );
    let times: Vec<_> = report.changes.listed()[1..]
        .iter()
        .map(|change| (change.time.unwrap().as_millis(), change.duration.unwrap().as_millis()))
        .collect();
    assert_eq!(times, [(64, 32), (128, 32)]);
    samples[2 * FRAME_VALUES..3 * FRAME_VALUES].fill(0);
    samples[4 * FRAME_VALUES..5 * FRAME_VALUES].fill(0);
    let (sound, problems) = decoded(&new);
    assert!(sound == samples && problems.is_empty());
}

#[test]
fn damaged_flac_frames_can_be_removed() {
    let (file, mut samples) = damaged();
    let (new, report) = repaired(&file, &with(DamagedSound::Remove));
    assert_eq!(report.outcome, Outcome::Repaired);
    samples.drain(4 * FRAME_VALUES..5 * FRAME_VALUES);
    samples.drain(2 * FRAME_VALUES..3 * FRAME_VALUES);
    assert_eq!(decoded(&new).0, samples);
}

#[test]
fn damaged_flac_frames_can_be_kept() {
    let (file, samples) = damaged();
    let (new, report) = repaired(&file, &with(DamagedSound::Keep));
    assert_eq!(report.outcome, Outcome::Improved);
    assert_eq!(report.after.unwrap().problems.count(), 1);
    assert_eq!(decoded(&new).0.len(), samples.len());
}

#[test]
fn damaged_ends_can_be_trimmed() {
    let intact = intact();
    let mut file = intact.file;
    for index in [0, 1, 3, 6] {
        file[intact.frames[index].start + 40] ^= 0x10;
    }
    let options = RepairOptions {
        trim_start: true,
        trim_end: true,
        ..RepairOptions::default()
    };
    let (new, report) = repaired(&file, &options);
    assert_eq!(report.outcome, Outcome::Repaired);
    let mut samples = intact.samples;
    samples[3 * FRAME_VALUES..4 * FRAME_VALUES].fill(0);
    assert_eq!(decoded(&new).0, samples[2 * FRAME_VALUES..6 * FRAME_VALUES]);
}

#[test]
fn a_flac_file_without_its_start_is_found() {
    let intact = intact();
    let mut file = intact.file;
    file[..intact.frames[1].start + 10].fill(0);
    let (new, report) = repaired(&file, &RepairOptions::default());
    assert_eq!(report.outcome, Outcome::Repaired);
    assert_eq!(
        kinds(&report),
        [ChangeKind::ForeignBytesRemoved, ChangeKind::DescriptionRewritten]
    );
    assert_eq!(decoded(&new).0, intact.samples[2 * FRAME_VALUES..]);
}

#[test]
fn metadata_and_tags_around_the_sound_stay() {
    let sample = samples("flac")
        .into_iter()
        .find(|sample| sample.name == "s16_between_tags.flac")
        .unwrap();
    let mut file = sample.data;
    let middle = file.len() / 2;
    file[middle] ^= 0x10;
    let (new, report) = repaired(&file, &RepairOptions::default());
    assert_eq!(report.outcome, Outcome::Repaired);
    let marker = file.windows(4).position(|bytes| bytes == b"fLaC").unwrap();
    let info = marker + 8..marker + 42;
    assert_eq!(file[..info.start], new[..info.start]);
    assert_eq!(file[info.end..info.end + 18], new[info.end..info.end + 18]);
    assert_eq!(file[file.len() - 160..], new[new.len() - 160..]);
}

#[test]
fn files_are_only_created_when_there_is_something_to_write() {
    let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tmp/test_out");
    std::fs::create_dir_all(&directory).unwrap();
    let path = |name: &str| directory.join(format!("repair_{}_{name}", std::process::id()));
    let (input, output) = (path("in.flac"), path("out.flac"));
    let options = RepairOptions::default();

    std::fs::write(&input, intact().file).unwrap();
    assert_eq!(repair_file(&input, &output, &options).unwrap().outcome, Outcome::Intact);
    assert!(!output.exists());

    std::fs::write(&input, damaged().0).unwrap();
    assert_eq!(
        repair_file(&input, &output, &options).unwrap().outcome,
        Outcome::Repaired
    );
    assert_eq!(std::fs::read(&output).unwrap(), repaired(&damaged().0, &options).0);
    repair_file(&input, &output, &options).unwrap_err();
    repair_file(&input, &input, &options).unwrap_err();
    assert_eq!(std::fs::read(&input).unwrap(), damaged().0);
    std::fs::remove_file(input).unwrap();
    std::fs::remove_file(output).unwrap();
}

/// Every tenth or so bit of a file whose checksums tell the place of a wrong bit.
#[test]
fn a_single_wrong_bit_is_put_right() {
    for (directory, name, step) in [
        ("vorbis", "q5_stereo.ogg", 1009),
        ("oggflac", "s16_stereo.oga", 4001),
        ("matroska", "flac.mka", 4001),
        ("flac", "s16_stereo.flac", 1009),
    ] {
        let found = samples(directory).into_iter().find(|sample| sample.name == name);
        let whole = found.unwrap_or_else(|| panic!("no sample {name}")).data;
        let (mut damaged, mut restored) = (0, 0);
        for bit in (0..8 * whole.len()).step_by(step) {
            let mut file = whole.clone();
            file[bit / 8] ^= 1 << (bit % 8);
            let (new, report) = repaired(&file, &RepairOptions::default());
            if report.before.verdict != Verdict::Damaged {
                continue;
            }
            damaged += 1;
            if kinds(&report) == [ChangeKind::ByteCorrected] {
                assert_eq!(new, whole, "{name}, bit {bit}");
                restored += 1;
            }
        }
        assert!(
            damaged > 10 && restored * 10 >= damaged * 9,
            "{name}: {restored} of {damaged}"
        );
    }
}

/// Names, the size of the description, the number of channels and the size of the sound, which the other numbers tell.
#[test]
fn a_wrong_byte_in_the_headers_of_pcm_is_put_right() {
    for (directory, name, places) in [
        ("wav", "s16_stereo.wav", vec![0, 10, 13, 16, 22, 38, 43]),
        ("aiff", "s16_stereo.aiff", vec![1, 9, 14, 19, 21, 40, 42]),
        ("wav", "s16_big_endian.wav", vec![1, 10, 13, 16]),
        ("au", "s16_stereo.au", vec![1, 4, 7, 8, 10]),
        ("wav", "s16_rf64.wav", vec![1, 13, 16, 49, 53, 73]),
        ("wav", "s24_wave64.w64", vec![1, 5, 25, 43, 57, 105, 109, 122]),
        ("wav", "f32_wave64.w64", vec![1, 41, 122]),
        ("adpcm", "adx_stereo.adx", vec![0, 1, 2, 5, 6, 31]),
    ] {
        let found = samples(directory).into_iter().find(|sample| sample.name == name);
        let whole = found.unwrap_or_else(|| panic!("no sample {name}")).data;
        for place in places {
            let mut file = whole.clone();
            // More channels or bytes than there are is no damage that shows, none at all is.
            file[place] = if place == 22 || place == 21 { 0 } else { 0xf0 };
            let (new, report) = repaired(&file, &RepairOptions::default());
            assert_eq!(kinds(&report), [ChangeKind::ByteCorrected], "{name}, byte {place}");
            assert_eq!(report.outcome, Outcome::Repaired, "{name}, byte {place}");
            assert_eq!(new, whole, "{name}, byte {place}");
        }
    }
}

/// MP4 has no checksums of its own, only those of the frames and the MD5 of the sound.
#[test]
fn a_single_wrong_bit_of_flac_in_mp4_is_put_right() {
    let whole = samples("m4a").into_iter().find(|sample| sample.name == "flac.mp4");
    let whole = whole.unwrap().data;
    let mut demuxer = containers::open(&whole[..], &Control::default()).unwrap();
    let mut frames = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        frames.push(packet.offset as usize..packet.offset as usize + packet.data.len());
    }
    drop(demuxer);
    for frame in frames {
        for place in [frame.start + 2, frame.start + 40, frame.end - 1] {
            let mut file = whole.clone();
            file[place] ^= 0x08;
            let (new, report) = repaired(&file, &RepairOptions::default());
            assert_eq!(kinds(&report), [ChangeKind::ByteCorrected], "byte {place}");
            assert_eq!(new, whole, "byte {place}");
        }
    }
}

#[test]
fn damaged_frames_in_wav_become_silent() {
    for sample in samples("wav_frames") {
        let packets = |data: &[u8]| {
            let mut demuxer = containers::open(data, &Control::default()).unwrap();
            let mut packets = Vec::new();
            while let Some(packet) = demuxer.next_packet().unwrap() {
                packets.push((packet.offset as usize, packet.data.into_owned()));
            }
            packets
        };
        let frames = packets(&sample.data);
        let (place, frame) = &frames[5];
        // A header that is gone and, behind the sound, something that has to stay.
        let mut data = [&sample.data[..], b"note\x02\0\0\0ab"].concat();
        data[*place..place + 4].fill(0);
        let (file, report) = repaired(&data, &RepairOptions::default());
        assert_eq!(report.outcome, Outcome::Repaired, "{}: {report:?}", sample.name);
        assert_eq!(kinds(&report), [ChangeKind::Silenced], "{}", sample.name);
        assert!(file.ends_with(b"note\x02\0\0\0ab"), "{}", sample.name);
        let found = packets(&file);
        assert_eq!(found.len(), frames.len(), "{}", sample.name);
        for (index, (found, old)) in found.iter().zip(&frames).enumerate() {
            assert_eq!(found.1 == old.1, index != 5, "{}", sample.name);
        }

        // The sizes follow when a frame is left out.
        let (file, _) = repaired(&data, &with(DamagedSound::Remove));
        assert!(file.ends_with(b"note\x02\0\0\0ab"), "{}", sample.name);
        assert_eq!(packets(&file).len(), frames.len() - 1, "{}", sample.name);
        assert!(file.len() + 12 >= data.len() - frame.len() && file.len() < data.len());
        assert_eq!(file[4..8], (file.len() as u32 - 8).to_le_bytes(), "{}", sample.name);

        // Bytes that are gone between two frames, nearly two of them.
        let gone = frames[3].0 + frame.len() / 2..place + frame.len() / 4;
        let shorter = [&sample.data[..gone.start], &sample.data[gone.end..]].concat();
        let (file, report) = repaired(&shorter, &RepairOptions::default());
        assert_eq!(report.outcome, Outcome::Repaired, "{}: {report:?}", sample.name);
        let found = packets(&file);
        assert_eq!(found.len(), frames.len(), "{}", sample.name);
        assert!(
            found[..3] == frames[..3] && found[6..] == frames[6..],
            "{}",
            sample.name
        );

        // A size that cannot be right does not add silence.
        let mut wrong = shorter;
        let size_place = frames[0].0 - 4;
        wrong[size_place..size_place + 4].copy_from_slice(&0x7fff_0000_u32.to_le_bytes());
        let (file, _) = repaired(&wrong, &RepairOptions::default());
        assert!(packets(&file).len() < frames.len(), "{}", sample.name);

        // A cut file.
        let (file, report) = repaired(
            &sample.data[..frames[frames.len() - 2].0 + 20],
            &RepairOptions::default(),
        );
        assert_eq!(report.outcome, Outcome::Repaired, "{}: {report:?}", sample.name);
        assert_eq!(file[4..8], (file.len() as u32 - 8).to_le_bytes(), "{}", sample.name);
    }
}

/// A WAV of ffmpeg whose sound comes three times.
fn three_times(sample: &[u8]) -> Vec<u8> {
    const SAMPLES_IN_BLOCK: usize = 38;
    let place_of = |name: &[u8]| sample.windows(4).position(|bytes| bytes == name).unwrap();
    let (fact, data) = (place_of(b"fact") + 8, place_of(b"data") + 8);
    let sound = &sample[data..];
    let mut file = [&sample[..data], sound, sound, sound].concat();
    let field = |place: usize| usize::from(u16::from_le_bytes([sample[place], sample[place + 1]]));
    let samples = 3 * sound.len() / ADPCM_BLOCK_BYTES * field(SAMPLES_IN_BLOCK);
    let file_bytes = file.len() - 8;
    for (place, value) in [(4, file_bytes), (fact, samples), (data - 4, 3 * sound.len())] {
        file[place..place + 4].copy_from_slice(&(value as u32).to_le_bytes());
    }
    file
}

/// Of both files in `missing_bytes_of_adpcm_are_filled_up`.
const ADPCM_BLOCK_BYTES: usize = 256;

#[test]
fn missing_bytes_of_adpcm_are_filled_up() {
    const CHANNELS: usize = 2;
    const MISSING: usize = 1000;
    /// Begins inside of block 10 and ends in block 14.
    const LOST_BLOCKS: std::ops::Range<usize> = 10..15;
    for (directory, name, block_samples) in [("adpcm", "ms_stereo.wav", 244), ("adpcm_ima", "stereo.wav", 249)] {
        let found = samples(directory).into_iter().find(|sample| sample.name == name);
        let data = three_times(&found.unwrap().data);
        let sound = data.windows(4).position(|bytes| bytes == b"data").unwrap() + 8;
        let place = sound + LOST_BLOCKS.start * ADPCM_BLOCK_BYTES + 30;
        let mut damaged = data.clone();
        damaged.drain(place..place + MISSING);
        let (file, report) = repaired(&damaged, &RepairOptions::default());
        assert_eq!(report.outcome, Outcome::Repaired, "{name}");
        assert_eq!(kinds(&report), [ChangeKind::Silenced], "{name}");
        assert_eq!(file.len(), data.len(), "{name}");
        let mut expected = decoded(&data).0;
        expected[LOST_BLOCKS.start * block_samples * CHANNELS..LOST_BLOCKS.end * block_samples * CHANNELS].fill(0);
        assert_eq!(decoded(&file).0, expected, "{name}");
        // Chunks behind the sound lie where its last bytes should be.
        for chunk_bytes in [MISSING / 2, MISSING * 2] {
            let chunk = [
                &b"junk"[..],
                &(chunk_bytes as u32).to_le_bytes(),
                &vec![b'a'; chunk_bytes],
            ]
            .concat();
            let with_chunk = |file: &[u8]| {
                let mut file = [file, &chunk].concat();
                file[4..8].copy_from_slice(&((data.len() + chunk.len() - 8) as u32).to_le_bytes());
                file
            };
            let (new, report) = repaired(&with_chunk(&damaged), &RepairOptions::default());
            assert_eq!(kinds(&report), [ChangeKind::Silenced], "{name} {chunk_bytes}");
            assert_eq!(new, with_chunk(&file), "{name} {chunk_bytes}");
        }
        // Of a file that only ends too early nothing is filled up.
        let (_, report) = repaired(&data[..data.len() - MISSING], &RepairOptions::default());
        assert_eq!(kinds(&report), [ChangeKind::SizesCorrected], "{name}");
    }
}

#[test]
fn whole_missing_blocks_of_adpcm_are_filled_up() {
    const CHANNELS: usize = 2;
    const MISSING: usize = 4 * ADPCM_BLOCK_BYTES;
    /// Begins inside of block 4 and ends in block 8.
    const LOST_BLOCKS: std::ops::Range<usize> = 4..9;
    for (directory, name, block_samples) in [("adpcm", "ms_stereo.wav", 244), ("adpcm_ima", "stereo.wav", 249)] {
        let found = samples(directory).into_iter().find(|sample| sample.name == name);
        let data = found.unwrap().data;
        let sound = data.windows(4).position(|bytes| bytes == b"data").unwrap() + 8;
        let place = sound + LOST_BLOCKS.start * ADPCM_BLOCK_BYTES + 30;
        let mut damaged = data.clone();
        damaged.drain(place..place + MISSING);
        let (file, report) = repaired(&damaged, &RepairOptions::default());
        assert_eq!(kinds(&report), [ChangeKind::Silenced], "{name}");
        let mut expected = decoded(&data).0;
        expected[LOST_BLOCKS.start * block_samples * CHANNELS..LOST_BLOCKS.end * block_samples * CHANNELS].fill(0);
        assert_eq!(decoded(&file).0, expected, "{name}");
    }
}

#[test]
fn missing_bytes_of_bare_gsm_are_filled_up() {
    const FRAME_BYTES: usize = 33;
    const FRAME_SAMPLES: usize = 160;
    const COPIES: usize = 40;
    /// The first byte that is missing lies in this frame.
    const LOST: usize = 600;
    let sample = samples("gsm").into_iter().find(|sample| sample.name == "bare.gsm");
    let file = sample.unwrap().data.repeat(COPIES);
    let sound = decoded(&file).0;
    for missing in [1, 32, 40] {
        let place = LOST * FRAME_BYTES + 7;
        let mut damaged = file.clone();
        damaged.drain(place..place + missing);
        // One wrong mark behind the gap is no other gap.
        let mark = (LOST + 100) * FRAME_BYTES - missing;
        damaged[mark] ^= 0xf0;
        let (new, report) = repaired(&damaged, &RepairOptions::default());
        assert_eq!(kinds(&report), [ChangeKind::Silenced; 2], "{missing}");
        // Whole missing frames leave no trace.
        let gone = missing / FRAME_BYTES * FRAME_BYTES;
        assert_eq!(new.len(), file.len() - gone, "{missing}");
        let (found, problems) = decoded(&new);
        assert_eq!(problems.count(), 0, "{missing}");
        assert_eq!(
            found[..LOST * FRAME_SAMPLES],
            sound[..LOST * FRAME_SAMPLES],
            "{missing}"
        );
        // The filters forget what was before in a few frames, but not to the last bit.
        let end = &new[(LOST + 101) * FRAME_BYTES - gone..];
        assert_eq!(end, &file[(LOST + 101) * FRAME_BYTES..], "{missing}");

        let (played, problems) = decoded(&damaged);
        assert_ne!(problems.count(), 0, "{missing}");
        assert_eq!(played.len(), found.len(), "{missing}");
        assert_eq!(
            played[..LOST * FRAME_SAMPLES],
            sound[..LOST * FRAME_SAMPLES],
            "{missing}"
        );
        let energy = |sound: &[i32]| sound.iter().map(|&sample| f64::from(sample).powi(2)).sum::<f64>();
        let last = found.len() - 100 * FRAME_SAMPLES..;
        let difference: Vec<_> = played[last.clone()]
            .iter()
            .zip(&found[last.clone()])
            .map(|(a, b)| a - b)
            .collect();
        assert!(energy(&difference) <= 0.01 * energy(&found[last]), "{missing}");
    }
}

#[test]
fn lost_frames_of_latm_in_wav_become_silent() {
    const LOST: usize = 5;
    const HEADER_BYTES: usize = 3;
    let sample = samples("wav_latm").remove(0);
    let packets = |data: &[u8]| {
        let mut demuxer = containers::open(data, &Control::default()).unwrap();
        let mut packets = Vec::new();
        while let Some(packet) = demuxer.next_packet().unwrap() {
            packets.push((packet.offset as usize, packet.time, packet.data.into_owned()));
        }
        packets
    };
    let whole = packets(&sample.data);
    let mut data = sample.data;
    let place = whole[LOST].0;
    data[place..place + HEADER_BYTES].fill(0);
    let (file, report) = repaired(&data, &RepairOptions::default());
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    assert_eq!(kinds(&report), [ChangeKind::Silenced]);
    assert_eq!(file[4..8], (file.len() as u32 - 8).to_le_bytes());
    let found = packets(&file);
    assert_eq!(found.len(), whole.len());
    for (index, (found, old)) in found.iter().zip(&whole).enumerate() {
        assert_eq!(found.1, old.1, "{index}");
        assert_eq!(found.2 == old.2, index != LOST, "{index}");
    }
}
