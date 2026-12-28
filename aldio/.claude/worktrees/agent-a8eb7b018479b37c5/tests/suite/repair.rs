//! New files made from damaged ones: no damage is left, and everything that was good sounds the same.

use std::io::Cursor;

use aldio::{
    Control,
    check::Verdict,
    containers,
    repair::{ChangeKind, DamagedSound, Outcome, Repair, RepairOptions, repair, repair_file},
};

use crate::{
    flac_damage::{FRAME_VALUES, decoded, intact},
    samples::{LOSSLESS, LOSSY, samples},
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
        if sample.number("problems") == 0 {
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

#[test]
fn files_get_the_right_sizes() {
    let mut count = 0;
    for sample in ["wav", "aiff"].into_iter().flat_map(samples) {
        if sample.number("problems") > 0 {
            count += 1;
            let (file, report) = repaired(&sample.data, &RepairOptions::default());
            assert_eq!(report.outcome, Outcome::Repaired, "{}", sample.name);
            assert_eq!(kinds(&report), [ChangeKind::SizesCorrected]);
            assert_eq!(decoded(&file).0, decoded(&sample.data).0, "{}", sample.name);
        }
    }
    assert_eq!(count, 6);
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

        // A cut file.
        let (file, report) = repaired(
            &sample.data[..frames[frames.len() - 2].0 + 20],
            &RepairOptions::default(),
        );
        assert_eq!(report.outcome, Outcome::Repaired, "{}: {report:?}", sample.name);
        assert_eq!(file[4..8], (file.len() as u32 - 8).to_le_bytes(), "{}", sample.name);
    }
}
