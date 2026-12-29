//! Files of Matroska that get new clusters.

use std::{io::Cursor, ops::Range};

use audia::{
    check::{CheckOptions, Verdict, check},
    repair::{ChangeKind, DamagedSound, Outcome, Repair, RepairOptions, repair},
};

use crate::{
    mpeg_damage::{decoded, frames},
    samples::samples,
};

const LOSSLESS: [&str; 4] = ["alac.mka", "flac.mka", "pcm_s24be.mka", "wavpack.mka"];

fn file(name: &str) -> Vec<u8> {
    let found = samples("matroska").into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

fn repaired_with(file: &[u8], options: &RepairOptions) -> (Vec<u8>, Repair) {
    let before = check(file, &CheckOptions::default()).unwrap();
    assert_eq!(before.verdict, Verdict::Damaged, "{before:?}");
    let mut out = Cursor::new(Vec::new());
    let report = repair(file, &mut out, options).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    (out.into_inner(), report)
}

fn repaired(file: &[u8]) -> (Vec<u8>, Repair) {
    repaired_with(file, &RepairOptions::default())
}

fn kinds(report: &Repair) -> Vec<ChangeKind> {
    report.changes.listed().iter().map(|change| change.kind).collect()
}

#[test]
fn missing_bytes_cost_only_the_packets_that_held_them() {
    for name in LOSSLESS {
        let mut file = file(name);
        let packets = frames(&file);
        let (sound, _) = decoded(&file);
        let lost = &packets[packets.len() / 2];
        file.drain(lost.start + 10..lost.start + 40);
        let (new, report) = repaired(&file);
        assert_eq!(
            kinds(&report),
            [ChangeKind::TablesRewritten, ChangeKind::Silenced],
            "{name}"
        );
        let (found, problems) = decoded(&new);
        assert!(problems.is_empty());
        assert_eq!(found.len(), sound.len(), "{name}");
        let differs = |index: &usize| found[*index].to_bits() != sound[*index].to_bits();
        let first = (0..sound.len()).find(differs).unwrap();
        let last = (0..sound.len()).rev().find(differs).unwrap();
        assert!(last - first <= sound.len().div_ceil(packets.len()) * 3 / 2, "{name}");
        assert!(found[first..=last].iter().all(|&sample| sample == 0.0), "{name}");
    }
}

#[test]
fn a_cut_file_keeps_all_whole_packets() {
    for name in LOSSLESS {
        let mut file = file(name);
        let packets = frames(&file);
        let (sound, _) = decoded(&file);
        let count = packets.len() / 2;
        file.truncate(packets[count].start + 20);
        let (new, report) = repaired(&file);
        assert_eq!(kinds(&report), [ChangeKind::TablesRewritten], "{name}");
        let (found, _) = decoded(&new);
        assert_eq!(frames(&new).len(), count, "{name}");
        assert_eq!(found, sound[..found.len()], "{name}");
    }
}

#[test]
fn a_damaged_head_costs_no_sound() {
    /// The name of the format, the identifier and the size of the segment, the name of the table of elements.
    const PLACES: [usize; 5] = [19, 40, 45, 50, 54];
    for name in LOSSLESS {
        for place in PLACES {
            let mut file = file(name);
            let (sound, _) = decoded(&file);
            file[place] ^= 0x15;
            let (new, _) = repaired(&file);
            assert_eq!(decoded(&new).0, sound, "{name} at {place}");
        }
    }
}

#[test]
fn damaged_sound_can_be_removed() {
    let mut file = file("flac.mka");
    let packets = frames(&file);
    let (sound, _) = decoded(&file);
    file[packets[1].start + 30] ^= 1;
    file[packets[1].start + 60] ^= 1;
    let options = RepairOptions {
        damaged_sound: DamagedSound::Remove,
        ..RepairOptions::default()
    };
    let (new, report) = repaired_with(&file, &options);
    assert_eq!(kinds(&report), [ChangeKind::TablesRewritten, ChangeKind::Removed]);
    let (found, _) = decoded(&new);
    let removed = sound.len() - found.len();
    assert!(removed > 0 && found.ends_with(&sound[sound.len() - removed..]));
}

fn element(id: &[u8], parts: &[&[u8]]) -> Vec<u8> {
    let body = parts.concat();
    let size = 0x4000 | body.len() as u16;
    [id, &size.to_be_bytes(), &body].concat()
}

#[test]
fn pictures_are_copied_and_packets_that_share_a_block_are_told_apart() {
    const PICTURE: &[u8] = b"\x82\0\x05\x80 not damaged at all";
    let head = element(b"\x1a\x45\xdf\xa3", &[&element(b"\x42\x82", &[b"matroska"])]);
    let sound = element(
        b"\xe1",
        &[
            &element(b"\xb5", &[&8000_f64.to_be_bytes()]),
            &element(b"\x9f", &[&[1]]),
            &element(b"\x62\x64", &[&[16]]),
        ],
    );
    let track = |number: u8, kind: u8, codec: &[u8], more: &[u8]| {
        element(
            b"\xae",
            &[
                &element(b"\xd7", &[&[number]]),
                &element(b"\x83", &[&[kind]]),
                &element(b"\x86", &[codec]),
                more,
            ],
        )
    };
    let tracks = element(
        b"\x16\x54\xae\x6b",
        &[&track(1, 2, b"A_PCM/INT/LIT", &sound), &track(2, 1, b"V_TEST", &[])],
    );
    // Each block holds two packets of 80 samples.
    let block = |number: u8| {
        let time = number * 20;
        let samples = [number + 1, 0].repeat(160);
        element(b"\xa3", &[&[0x81, 0, time, 0x84, 1], &samples])
    };
    let cluster = element(
        b"\x1f\x43\xb6\x75",
        &[
            &element(b"\xe7", &[&[0]]),
            &block(0),
            &element(b"\xa3", &[PICTURE]),
            &block(1),
            &block(2),
        ],
    );
    let segment = [
        &b"\x18\x53\x80\x67\x01\xff\xff\xff\xff\xff\xff\xff"[..],
        &tracks,
        &cluster,
    ]
    .concat();
    let mut file = [head, segment].concat();
    let (whole, problems) = decoded(&file);
    assert!(problems.is_empty() && whole.len() == 480);

    let place = place_of(&file, &block(1));
    file[place..place + 3].fill(0);
    let (new, report) = repaired(&file);
    assert_eq!(kinds(&report), [ChangeKind::TablesRewritten, ChangeKind::Silenced]);
    place_of(&new, PICTURE);
    let mut expected = whole;
    expected[160..320].fill(0.0);
    assert_eq!(decoded(&new).0, expected);
}

/// The next cluster tells the time when the start of one is lost, or the time in it is wrong.
#[test]
fn sound_stays_in_its_place_when_the_time_of_a_cluster_is_lost() {
    const CLUSTER: [u8; 4] = [0x1f, 0x43, 0xb6, 0x75];
    const TIMESTAMP: u8 = 0xe7;
    let healthy = file("flac_clusters.mka");
    let (sound, _) = decoded(&healthy);
    let clusters: Vec<_> = healthy
        .windows(4)
        .enumerate()
        .filter(|(_, id)| *id == CLUSTER)
        .collect();
    assert!(clusters.len() >= 4);
    let packet_samples = 128 * 2;
    // Behind the last one nothing tells the time.
    for (index, &(place, _)) in clusters.iter().enumerate().take(clusters.len() - 1).skip(1) {
        let head = &healthy[place..place + 24];
        let id = place + head.iter().rposition(|&id| id == TIMESTAMP).unwrap();
        // The last byte of a number with one or two of them.
        let time = id + 1 + usize::from(healthy[id + 1] & 0x7f);
        for wrong in [1, 0x40, 0x80] {
            let mut damaged = healthy.clone();
            damaged[time] ^= wrong;
            assert!(decoded(&damaged).0 == sound, "{index} {wrong}");
        }
        let mut damaged = healthy.clone();
        damaged[place - 20..place + 24].fill(0);
        for (found, what) in [
            (decoded(&damaged).0, "played"),
            (decoded(&repaired(&damaged).0).0, "repaired"),
        ] {
            assert_eq!(found.len(), sound.len(), "{index} {what}");
            let wrong = found
                .iter()
                .zip(&sound)
                .filter(|(new, old)| new.to_bits() != old.to_bits());
            assert!(wrong.count() <= 2 * packet_samples, "{index} {what}");
        }
    }
}

/// Steps between clusters that no number can hold twice.
#[test]
fn clusters_far_apart_are_read() {
    let live = file("flac_live.mka");
    let block = element(&[0xa3], &[&[0x81, 0, 0, 0x80], &[0; 20]]);
    let cluster = |time: u64| {
        element(
            &[0x1f, 0x43, 0xb6, 0x75],
            &[&element(&[0xe7], &[&time.to_be_bytes()]), &block],
        )
    };
    let far = [cluster(i64::MAX as u64 - 1), cluster(3), cluster(i64::MAX as u64)].concat();
    let data = [live, far].concat();
    let report = check(data.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Damaged);
}

/// The first packet of Vorbis has no samples, and writers may give each cluster its own share of packets.
#[test]
fn a_cluster_at_the_time_of_the_first_packet_of_vorbis_is_right() {
    const TIMES: [u8; 14] = [0, 0, 3, 16, 39, 62, 86, 109, 132, 155, 179, 192, 194, 197];
    let healthy = file_in("webm", "vorbis.webm");
    let head = &healthy[..place_of(&healthy, &[0x1f, 0x43, 0xb6, 0x75])];
    let packets = packets(&healthy);
    assert_eq!(packets.len(), TIMES.len());
    let cluster = |places: Range<usize>| {
        let start = TIMES[places.start];
        let blocks: Vec<_> = places
            .map(|place| element(&[0xa3], &[&[0x81, 0, TIMES[place] - start, 0x80], &packets[place]]))
            .collect();
        element(
            &[0x1f, 0x43, 0xb6, 0x75],
            &[&element(&[0xe7], &[&[start]]), &blocks.concat()],
        )
    };
    let mut data = [head, &cluster(0..1), &cluster(1..9), &cluster(9..14)].concat();
    let segment = place_of(&data, &[0x18, 0x53, 0x80, 0x67]) + 4;
    let size = (data.len() - segment - 8) as u64 | 1 << 56;
    data[segment..segment + 8].copy_from_slice(&size.to_be_bytes());
    let report = check(data.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems);
}

/// Where bytes are for the first time.
fn place_of(data: &[u8], wanted: &[u8]) -> usize {
    data.windows(wanted.len()).position(|bytes| bytes == wanted).unwrap()
}

const SELF_DESCRIBING: [(&str, &str); 4] = [
    ("matroska", "flac.mka"),
    ("webm", "mp3.mka"),
    ("webm", "aac.mka"),
    ("webm", "he_v2.mka"),
];

fn file_in(directory: &str, name: &str) -> Vec<u8> {
    let found = samples(directory).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

fn packets(data: &[u8]) -> Vec<Vec<u8>> {
    frames(data).into_iter().map(|place| data[place].to_vec()).collect()
}

#[test]
fn a_lost_start_costs_only_what_it_held() {
    for (directory, name) in SELF_DESCRIBING {
        let file = file_in(directory, name);
        let places = frames(&file);
        let old = packets(&file);
        for lost in [0, 1, places.len() / 2] {
            // The rest of a packet, or everything in front of the first cluster and some bytes of it.
            let from = if lost == 0 {
                places[0].start - 12
            } else {
                places[lost - 1].start + 5
            };
            let mut out = Cursor::new(Vec::new());
            let report = repair(&file[from..], &mut out, &RepairOptions::default()).unwrap();
            assert_eq!(report.outcome, Outcome::Repaired, "{name} {lost}: {report:?}");
            let new = packets(out.get_ref());
            assert!(old.ends_with(&new), "{name} {lost}: {} of {}", new.len(), old.len());
            assert!(
                new.len() + 1 >= old.len() - lost,
                "{name} {lost}: {} of {}",
                new.len(),
                old.len()
            );
        }
    }
}

#[test]
fn a_lost_description_of_the_tracks_is_guessed() {
    const TRACKS: [u8; 4] = [0x16, 0x54, 0xae, 0x6b];
    for (directory, name) in SELF_DESCRIBING {
        let mut file = file_in(directory, name);
        let old = packets(&file);
        let place = (0..file.len())
            .rfind(|&place| file[place..].starts_with(&TRACKS))
            .unwrap();
        file[place..place + 60].fill(0);
        let (new, _) = repaired(&file);
        assert_eq!(packets(&new), old, "{name}");
    }
}

#[test]
fn without_a_description_of_vorbis_nothing_is_written() {
    let file = file_in("webm", "vorbis.webm");
    let from = frames(&file)[1].start;
    let report = repair(&file[from..], &mut Cursor::new(Vec::new()), &RepairOptions::default()).unwrap();
    assert!(!report.outcome.is_written(), "{report:?}");
}

#[test]
fn a_whole_file_behind_something_else_is_unknown() {
    let data = [&[b'*'; 512][..], &file("flac.mka")].concat();
    let report = check(&*data, &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Unsupported, "{report:?}");
}

#[test]
fn packets_compressed_with_zlib() {
    // 160 samples of 7, written by zlib.
    const SEVENS: &[u8] = b"\x78\xda\x63\x67\x60\x1f\x85\x14\x40\x00\xc1\xbe\x04\x61";
    const PCM: &[u8] = b"A_PCM/INT/LIT";
    let head = element(b"\x1a\x45\xdf\xa3", &[&element(b"\x42\x82", &[b"matroska"])]);
    let sound = element(
        b"\xe1",
        &[
            &element(b"\xb5", &[&8000_f64.to_be_bytes()]),
            &element(b"\x62\x64", &[&[16]]),
        ],
    );
    // An encoding whose fields all have their usual values.
    let packing = element(b"\x6d\x80", &[&element(b"\x62\x40", &[&element(b"\x50\x34", &[])])]);
    let track = element(
        b"\xae",
        &[
            &element(b"\xd7", &[&[1]]),
            &element(b"\x83", &[&[2]]),
            &element(b"\x86", &[PCM]),
            &sound,
            &packing,
        ],
    );
    let block = |number: u8| element(b"\xa3", &[&[0x81, 0, number * 20, 0x80], SEVENS]);
    let cluster = element(
        b"\x1f\x43\xb6\x75",
        &[&element(b"\xe7", &[&[0]]), &block(0), &block(1), &block(2)],
    );
    let segment = element(
        b"\x18\x53\x80\x67",
        &[&element(b"\x16\x54\xae\x6b", &[&track]), &cluster],
    );
    let mut file = [head, segment].concat();
    let (whole, problems) = decoded(&file);
    assert!(problems.is_empty(), "{problems:?}");
    assert_eq!(whole, [7.0 / 32768.0; 480]);

    let first = place_of(&file, SEVENS);
    let second = first + SEVENS.len() + place_of(&file[first + SEVENS.len()..], SEVENS);
    file[second + 5] ^= 0x10;
    let (new, _) = repaired(&file);
    let mut expected = whole;
    expected[160..320].fill(0.0);
    assert_eq!(decoded(&new).0, expected);
}
