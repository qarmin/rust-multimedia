//! Verdicts over the generated samples, healthy and damaged.
#![cfg(all(feature = "check", feature = "mp4", feature = "h264"))]

use std::{fs, path::Path};

use vidia::{
    Control, Error, Threads,
    check::{CheckOptions, Depth, ProblemKind, Report, Verdict, check},
};

use crate::support::UNFINISHED;

const SAMPLE: &str = "h264/main_cabac_b.mp4";

fn read(name: &str) -> Vec<u8> {
    fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus").join(name)).unwrap()
}

fn verdict_of(data: &[u8]) -> Report {
    check(data, &CheckOptions::default()).unwrap()
}

/// Offset and size of the video packets `ffprobe` found.
fn packets(name: &str) -> Vec<(usize, usize)> {
    let text = String::from_utf8(read(&format!("{name}.packets"))).unwrap();
    text.lines()
        .map(|line| {
            let mut fields = line.split('\t').skip(3).map(|field| field.parse().unwrap_or(0));
            let size = fields.next().unwrap();
            (fields.next().unwrap(), size)
        })
        .collect()
}

#[test]
fn healthy_samples_are_intact_with_any_number_of_threads() {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus");
    let mut checked = 0;
    for directory in fs::read_dir(corpus).unwrap().map(Result::unwrap) {
        let expected = if directory.file_name() == "unsupported" {
            Verdict::Unsupported
        } else {
            Verdict::Intact
        };
        for path in fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
        {
            if path
                .extension()
                .is_some_and(|suffix| suffix == "frames" || suffix == "blocks" || suffix == "packets")
            {
                continue;
            }
            let data = fs::read(&path).unwrap();
            let reports = [1, 3].map(|threads| {
                let options = CheckOptions {
                    threads: Threads::new(threads),
                    ..CheckOptions::default()
                };
                check(&data, &options).unwrap()
            });
            assert_eq!(reports[0], reports[1], "{path:?}");
            let expected = if path.ends_with(UNFINISHED) {
                Verdict::Damaged
            } else {
                expected
            };
            assert_eq!(reports[0].verdict, expected, "{path:?}: {:?}", reports[0]);
            checked += 1;
        }
    }
    assert!(checked > 0);
}

/// As at the end of the conformance stream `DBLK_A_MAIN10_VIXS_3`.
#[cfg(feature = "hevc")]
#[test]
fn surplus_byte_behind_the_last_slice_is_no_damage() {
    let mut data = read("bare/main.hevc");
    data.push(0xFF);
    assert_eq!(verdict_of(&data).verdict, Verdict::Intact);
    data.push(0xFF);
    assert_eq!(verdict_of(&data).verdict, Verdict::Damaged);
}

#[cfg(feature = "avi")]
#[test]
fn leftovers_behind_the_index_of_an_avi_file_are_no_damage() {
    let healthy = read("avi/audio_mp3.avi");
    // zeros that are no header, a chunk nobody knows, and one that is longer than the file
    for junk in [
        &[0, 0, 0xB8, 0x2E, 1, 2, 3, 4, 5, 6][..],
        b"FXTC\x02\0\0\0abcdefghijkl",
        b"abcdefghijkl",
    ] {
        let report = verdict_of(&[&healthy, junk].concat());
        assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);
        let index = healthy.windows(4).position(|name| name == b"idx1").unwrap();
        let report = verdict_of(&[&healthy[..index], junk].concat());
        assert_eq!(report.verdict, Verdict::Damaged);
    }
}

/// As old programs write them.
#[cfg(feature = "avi")]
#[test]
fn avi_chunks_may_lack_the_byte_behind_odd_sizes() {
    const UNPADDED: &[u8] = b"JUNK\x03\0\0\0abc";
    let mut data = read("avi/audio_mp3.avi");
    let healthy = verdict_of(&data);
    let place = |data: &[u8], name: &[u8]| data.windows(4).position(|bytes| bytes == name).unwrap();
    let index = place(&data, b"idx1");
    for list in [4, place(&data, b"movi") - 4] {
        let size: [u8; 4] = data[list..list + 4].try_into().unwrap();
        let size = u32::from_le_bytes(size) + UNPADDED.len() as u32;
        data[list..list + 4].copy_from_slice(&size.to_le_bytes());
    }
    data.splice(index..index, UNPADDED.iter().copied());
    let report = verdict_of(&data);
    assert_eq!(
        (report.verdict, report.packets),
        (Verdict::Intact, healthy.packets),
        "{:?}",
        report.problems
    );
}

/// DVDs fill sectors behind an end code with ones.
#[cfg(feature = "mpegps")]
#[test]
fn filler_between_packs_is_no_damage() {
    const PACK: [u8; 4] = [0, 0, 1, 0xBA];
    let data = read("mpegps/h264.vob");
    let packs = data.windows(4).enumerate().filter(|(_, bytes)| *bytes == PACK);
    let second = packs.map(|(at, _)| at).nth(1).unwrap();
    let filled = [
        &data[..second],
        &[0, 0, 1, 0xB9],
        &[0xFF; 700],
        &data[second..],
        &[0xFF; 700],
    ]
    .concat();
    let report = verdict_of(&filled);
    let healthy = verdict_of(&data);
    assert_eq!(
        (report.verdict, report.frames),
        (Verdict::Intact, healthy.frames),
        "{:?}",
        report.problems
    );
}

#[test]
fn empty_tracks_of_quicktime_are_no_damage() {
    let mut data = read("mp4/audio_moov_last.mp4");
    let moov = data.windows(4).position(|name| name == b"moov").unwrap() - 4;
    let end = moov + u32::from_be_bytes(data[moov..moov + 4].try_into().unwrap()) as usize;
    let track = [b"trak", b"mdia", b"minf", b"stbl"]
        .iter()
        .rev()
        .fold(Vec::new(), |inner, name| {
            let size = inner.len() as u32 + 8;
            [&size.to_be_bytes()[..], &name[..], &inner].concat()
        });
    let size = (end - moov + track.len()) as u32;
    data[moov..moov + 4].copy_from_slice(&size.to_be_bytes());
    data.splice(end..end, track);
    assert_eq!(verdict_of(&data).verdict, Verdict::Intact);
}

/// The encoder of `YouTube` ends the data of a slice up to 6 bits late.
#[cfg(feature = "h264")]
#[test]
fn surplus_bits_behind_the_arithmetic_code_are_no_damage() {
    const LATE_END: u8 = 0x80;
    let data = read("bare/slices.h264");
    let starts = data.windows(3).enumerate().filter(|(_, bytes)| *bytes == [0, 0, 1]);
    let starts: Vec<_> = starts.map(|(at, _)| at).collect();
    let mut late = 0;
    for &end in starts.iter().skip(starts.len() / 2) {
        let whole = data[..end].strip_suffix(&[0]).unwrap_or(&data[..end]);
        if verdict_of(whole).verdict != Verdict::Intact {
            continue;
        }
        late += usize::from(verdict_of(&[whole, &[LATE_END]].concat()).verdict == Verdict::Intact);
        assert_eq!(verdict_of(&[whole, &[0, LATE_END]].concat()).verdict, Verdict::Damaged);
    }
    assert!(late > 0);
}

#[test]
fn damaged_picture_is_reported_at_its_place() {
    let mut data = read(SAMPLE);
    let (offset, size) = packets(SAMPLE)[2];
    data[offset + size / 2..offset + size * 3 / 4].fill(0x55);
    let report = verdict_of(&data);
    assert_eq!(report.verdict, Verdict::Damaged);
    let first = &report.problems[0];
    assert_eq!(first.kind, ProblemKind::Video);
    let place = first.offset.unwrap() as usize;
    assert!((offset..offset + size).contains(&place), "{first:?}");
    assert!(first.time.is_some());
}

/// Offset and size of the packets that are no video.
#[cfg(feature = "sound")]
fn sound_packets(data: &[u8]) -> Vec<(usize, usize)> {
    let mut demuxer = vidia::containers::open(data, vidia::Limits::default(), &vidia::Cancel::default()).unwrap();
    let tracks = demuxer.info().tracks.clone();
    let video = tracks.iter().find(|track| track.video().is_some()).unwrap().id;
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        if packet.track != video {
            packets.push((packet.offset as usize, packet.data.len()));
        }
    }
    packets
}

#[cfg(all(feature = "sound", feature = "mkv", feature = "flv"))]
#[test]
fn damaged_sound_is_reported_at_its_place() {
    for name in [
        "mp4/audio_faststart.mp4",
        "mp4/audio_ac3.mp4",
        "mkv/audio_aac_5_1.mkv",
        "mkv/audio_eac3.mkv",
        "mkv/audio_flac.mkv",
        "flv/audio_aac.flv",
    ] {
        let mut data = read(name);
        let healthy = verdict_of(&data);
        assert!(healthy.unverified.is_empty(), "{name}: {:?}", healthy.unverified);
        let packets = sound_packets(&data);
        let (offset, size) = packets[packets.len() / 2];
        data[offset + size / 4..offset + size * 3 / 4].fill(0xAA);
        let report = verdict_of(&data);
        assert_eq!(report.verdict, Verdict::Damaged, "{name}");
        // the checksum of a Matroska cluster is wrong as well
        let sound = report
            .problems
            .iter()
            .filter(|problem| problem.kind == ProblemKind::Sound);
        let found: Vec<_> = sound.map(|problem| problem.offset).collect();
        assert_eq!(found, [Some(offset as u64)], "{name}");
        #[cfg(feature = "repair")]
        assert_only_sound_is_lost(name, &data);
    }
}

#[cfg(all(feature = "sound", feature = "mkv", feature = "flv"))]
#[test]
fn lost_packets_of_unread_sound_are_reported() {
    for name in ["mkv/audio_mp3.mkv", "flv/audio_mp3.flv", "mkv/audio_opus.mkv"] {
        let mut data = read(name);
        let healthy = verdict_of(&data);
        assert_eq!(healthy.verdict, Verdict::Intact, "{name}");
        assert_eq!(healthy.unverified.len(), 1, "{name}: {:?}", healthy.unverified);
        let packets = sound_packets(&data);
        let (offset, size) = packets[packets.len() / 2];
        data[offset..offset + size].fill(0);
        let report = verdict_of(&data);
        let sound = report
            .problems
            .iter()
            .filter(|problem| problem.kind == ProblemKind::Sound);
        let found: Vec<_> = sound.map(|problem| problem.offset).collect();
        assert_eq!(found, [Some(offset as u64)], "{name}");
        #[cfg(feature = "repair")]
        assert_only_sound_is_lost(name, &data);
    }
}

#[cfg(all(feature = "sound", feature = "repair"))]
fn assert_only_sound_is_lost(name: &str, data: &[u8]) {
    use vidia::repair::{Outcome, RepairOptions, repair};

    let Outcome::Repaired(result) = repair(data, &RepairOptions::default()).unwrap() else {
        panic!("{name} is not repaired");
    };
    assert_eq!((result.sound_lost, result.frames_lost), (Some(1), 0), "{name}");
    let mut repaired = Vec::new();
    result.output.write_to(&mut repaired).unwrap();
    assert_eq!(verdict_of(&repaired).verdict, Verdict::Intact, "{name}");
}

#[cfg(all(feature = "sound", feature = "mpegts"))]
#[test]
fn damaged_sound_in_a_transport_stream() {
    /// In the second frame of the packet, behind its header.
    const INSIDE: usize = 120;
    let name = "mpegts/h264_open_gop.ts";
    let mut data = read(name);
    assert!(verdict_of(&data).unverified.is_empty());
    let packets = sound_packets(&data);
    let (offset, _) = packets[packets.len() / 2];
    data[offset + INSIDE..offset + INSIDE + 4].fill(0xAA);
    let report = verdict_of(&data);
    let found: Vec<_> = report
        .problems
        .iter()
        .map(|problem| (problem.kind, problem.offset))
        .collect();
    assert_eq!(found, [(ProblemKind::Sound, Some(offset as u64))]);
    #[cfg(feature = "repair")]
    assert_only_sound_is_lost(name, &data);
}

fn fragments(data: &[u8]) -> Vec<usize> {
    const SIZE_BYTES: usize = 4;
    (SIZE_BYTES..data.len())
        .filter(|&at| data[at..].starts_with(b"moof"))
        .map(|at| at - SIZE_BYTES)
        .collect()
}

#[test]
fn fragments_behind_other_data_are_found_and_reported() {
    let data = read("mp4/fragmented.mp4");
    let healthy = verdict_of(&data);
    let second = fragments(&data)[1];
    let junk = [0xA5; 100];
    let report = verdict_of(&[&data[..second], &junk, &data[second..]].concat());
    let found: Vec<_> = report
        .problems
        .iter()
        .map(|problem| (problem.kind, problem.offset))
        .collect();
    assert_eq!(found, [(ProblemKind::Structure, Some(second as u64))]);
    assert_eq!(report.frames, healthy.frames);
    // behind the last box nobody misses anything
    assert_eq!(verdict_of(&[&data[..], &junk].concat()).verdict, Verdict::Intact);
}

#[test]
fn missing_fragments_are_reported() {
    let data = read("mp4/fragmented.mp4");
    let starts = fragments(&data);
    let [_, from, to, ..] = starts[..] else {
        panic!("the sample has too few fragments");
    };
    let report = verdict_of(&[&data[..from], &data[to..]].concat());
    assert_eq!(report.verdict, Verdict::Damaged, "{report:?}");
    assert_eq!(report.problems[0].offset, Some(from as u64));
    let last = *starts.last().unwrap();
    assert_eq!(
        verdict_of(&[&data[..starts[0]], &data[last..]].concat()).verdict,
        Verdict::Intact
    );
}

#[cfg(all(feature = "sound", feature = "mpegps"))]
#[test]
fn damaged_sound_of_a_dvd() {
    let name = "mpegps/ac3.vob";
    let mut data = read(name);
    assert!(verdict_of(&data).unverified.is_empty());
    let packets = sound_packets(&data);
    let (offset, size) = packets[packets.len() / 2];
    data[offset + size / 2..offset + size / 2 + 4].fill(0xAA);
    let report = verdict_of(&data);
    let kinds: Vec<_> = report.problems.iter().map(|problem| problem.kind).collect();
    assert_eq!(kinds, [ProblemKind::Sound]);
    #[cfg(feature = "repair")]
    assert_only_sound_is_lost(name, &data);
}

#[test]
fn cut_file_misses_data() {
    let data = read(SAMPLE);
    let (offset, size) = packets(SAMPLE)[5];
    let report = verdict_of(&data[..offset + size / 2]);
    assert_eq!(report.verdict, Verdict::Damaged);
}

#[test]
#[cfg(feature = "mpegts")]
fn recordings_may_begin_anywhere_but_not_miss_packets() {
    const PACKET: usize = 188;
    let data = read("mpegts/h264_open_gop.ts");
    let middle = data.len() / PACKET / 3 * PACKET;
    let report = verdict_of(&data[middle..]);
    assert_eq!(report.verdict, Verdict::Intact, "{report:?}");
    assert!(report.frames > 0);
    let missing = [&data[..middle], &data[middle + PACKET..]].concat();
    assert_eq!(verdict_of(&missing).verdict, Verdict::Damaged);
    assert_eq!(verdict_of(&data[..middle + PACKET / 2]).verdict, Verdict::Damaged);
}

/// Both files number their streams the same way, so only the tables tell that the pictures behind the joint are of another kind.
#[test]
#[cfg(all(feature = "mpegts", feature = "mpeg4", feature = "hevc"))]
fn another_codec_behind_a_joint_is_no_damage() {
    let (first, second) = (read("mpegts/mpeg4.ts"), read("mpegts/hevc.ts"));
    let report = verdict_of(&[&first[..], &second, &first].concat());
    assert_eq!(report.verdict, Verdict::Unsupported, "{report:?}");
    assert_eq!(report.frames, 2 * verdict_of(&first).frames);
}

/// The counter of a packet has four bits, so that packets around a joint may have the same one by chance.
#[test]
#[cfg(feature = "mpegts")]
fn joined_recordings_lose_no_packets() {
    const PACKET: usize = 188;
    const COUNTER: u8 = 0x0F;
    let data = read("mpegts/h264_open_gop.ts");
    let frames = verdict_of(&data).frames;
    for shift in 0..=COUNTER {
        let mut second = data.clone();
        for packet in second.as_chunks_mut::<PACKET>().0 {
            packet[3] = packet[3] & !COUNTER | (packet[3] + shift) & COUNTER;
        }
        let report = verdict_of(&[&data[..], &second].concat());
        assert_eq!(
            (report.verdict, report.frames),
            (Verdict::Intact, 2 * frames),
            "{shift}"
        );
    }
    let middle = data.len() / PACKET / 2 * PACKET;
    let twice = [&data[..middle + PACKET], &data[middle..]].concat();
    let report = verdict_of(&twice);
    assert_eq!((report.verdict, report.frames), (Verdict::Intact, frames));
}

#[test]
#[cfg(feature = "mpegts")]
fn threads_change_nothing_in_the_report() {
    const PACKET: usize = 188;
    let healthy = read("mpegts/h264_open_gop.ts");
    let mut damaged = healthy.clone();
    let middle = damaged.len() / 2;
    for payload in damaged[..middle]
        .as_chunks_mut::<PACKET>()
        .0
        .iter_mut()
        .skip(middle / PACKET / 2)
    {
        payload[PACKET / 2] ^= 0xFF;
    }
    for (data, verdict) in [(healthy, Verdict::Intact), (damaged, Verdict::Damaged)] {
        let [alone, together] = [1, 4].map(|threads| {
            let options = CheckOptions {
                threads: Threads::new(threads),
                ..CheckOptions::default()
            };
            check(&data, &options).unwrap()
        });
        assert_eq!(alone.verdict, verdict);
        assert_eq!((alone.frames, &alone.problems), (together.frames, &together.problems));
    }
}

/// The first picture of the next group is lent to the leading pictures of this one, and the fault may only show up then.
#[test]
#[cfg(feature = "hevc")]
fn faults_right_before_another_group_are_never_lost() {
    const LAST_OF_GROUP: usize = 4;
    const ATTEMPTS: usize = 40;
    for name in ["hevc/open_gop.mp4", "h264/open_gop.mp4"] {
        for index in LAST_OF_GROUP - 1..=LAST_OF_GROUP {
            let mut data = read(name);
            let (offset, size) = packets(name)[index];
            data[offset + size / 2] ^= 0xFF;
            let alone = verdict_of(&data);
            assert_eq!(alone.verdict, Verdict::Damaged);
            let options = CheckOptions {
                threads: Threads::new(4),
                ..CheckOptions::default()
            };
            for _ in 0..ATTEMPTS {
                assert_eq!(check(&data, &options).unwrap(), alone, "{name}, packet {index}");
            }
        }
    }
}

#[test]
fn zeros_and_nothing_are_damage_but_foreign_data_is_unsupported() {
    assert_eq!(verdict_of(&[]).verdict, Verdict::Damaged);
    assert_eq!(verdict_of(&[0; 5000]).verdict, Verdict::Damaged);
    assert_eq!(verdict_of(b"plain text, not a video").verdict, Verdict::Unsupported);
}

#[test]
fn options_limit_the_work() {
    let mut data = read(SAMPLE);
    for (offset, size) in packets(SAMPLE) {
        data[offset + size / 2] ^= 0xFF;
    }
    let all = verdict_of(&data);
    assert!(all.problem_count > 2, "{all:?}");
    let limited = CheckOptions {
        max_problems: 2,
        ..CheckOptions::default()
    };
    let limited = check(&data, &limited).unwrap();
    assert_eq!(limited.problems, all.problems[..2]);
    assert_eq!(limited.problem_count, all.problem_count);
    let first = CheckOptions {
        stop_early: true,
        ..CheckOptions::default()
    };
    assert!(check(&data, &first).unwrap().problem_count < all.problem_count);
    let structure = CheckOptions {
        depth: Depth::Structure,
        ..CheckOptions::default()
    };
    let structure = check(&data, &structure).unwrap();
    assert_eq!((structure.verdict, structure.frames), (Verdict::Intact, 0));
}

#[test]
fn cancelled_check_has_no_verdict() {
    let options = CheckOptions {
        control: Control::default(),
        ..CheckOptions::default()
    };
    options.control.cancel();
    assert!(matches!(check(&read(SAMPLE), &options), Err(Error::Cancelled)));
}

/// Errors by packet and how many pictures there were, of the first video track.
#[cfg(all(feature = "hevc", feature = "vp9"))]
fn judged(data: &[u8], only_checks: bool, damage: Option<usize>) -> Option<(Vec<String>, usize)> {
    use vidia::{Cancel, Limits, codecs, containers};
    const DAMAGED_BYTES: usize = 40;
    let (limits, cancel) = (Limits::default(), Cancel::default());
    let mut demuxer = containers::open(data, limits, &cancel).ok()?;
    let track = demuxer
        .info()
        .tracks
        .iter()
        .find(|track| track.video().is_some())?
        .clone();
    let mut decoder = codecs::open(&track, limits, &cancel).ok()?;
    if only_checks {
        decoder.only_check();
    }
    let (mut errors, mut count, mut number) = (Vec::new(), 0, 0);
    while let Ok(Some(mut packet)) = demuxer.next_packet() {
        if packet.track != track.id {
            continue;
        }
        let size = packet.data.len();
        if damage.is_some_and(|seed| number % 5 == seed) && size > DAMAGED_BYTES {
            let start = size * (number + 1) % (size - DAMAGED_BYTES);
            for byte in &mut packet.data.to_mut()[start..start + DAMAGED_BYTES] {
                *byte = byte.wrapping_mul(29).wrapping_add(7);
            }
        }
        number += 1;
        errors.extend(decoder.send(&packet).err().map(|error| format!("{number}: {error}")));
        while decoder.skip() {
            count += 1;
        }
    }
    errors.extend(decoder.flush().err().map(|error| format!("end: {error}")));
    while decoder.skip() {
        count += 1;
    }
    Some((errors, count))
}

#[cfg(all(feature = "hevc", feature = "vp9"))]
#[test]
fn decoders_find_the_same_without_samples() {
    let mut damaged = 0;
    let directories = [
        "asf", "av1", "avi", "dnxhd", "dv", "flv", "h263", "h264", "hevc", "mpeg1", "mpeg2", "mpeg4", "msmpeg4", "ogg",
        "prores", "vp8", "vp9",
    ];
    for directory in directories {
        let directory = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/corpus")
            .join(directory);
        for path in fs::read_dir(directory).unwrap().map(|entry| entry.unwrap().path()) {
            let data = fs::read(&path).unwrap();
            for damage in [None, Some(1), Some(3)] {
                let with_samples = judged(&data, false, damage);
                assert_eq!(
                    with_samples,
                    judged(&data, true, damage),
                    "{} {damage:?}",
                    path.display()
                );
                damaged += usize::from(with_samples.is_some_and(|(errors, _)| !errors.is_empty()));
            }
        }
    }
    assert!(damaged > 20, "{damaged}");
}
