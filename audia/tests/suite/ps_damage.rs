//! MPEG program streams with several streams, as films are, that lost packs: silence takes the place of the sound in them.

use std::io::Cursor;

use audia::{
    ReaderOptions,
    check::{CheckOptions, Verdict, check},
    decode,
    repair::{ChangeKind, Outcome, RepairOptions, repair},
};

use crate::samples::samples;

const SECTOR: usize = 2048;
const PACK: [u8; 4] = [0, 0, 1, 0xba];

/// Two streams of the same sound, each in packs of its own, with times in every one.
fn film(folder: &str, name: &str) -> Vec<u8> {
    let sample = samples(folder).into_iter().find(|sample| sample.name == name).unwrap();
    let mut film = Vec::new();
    for pack in sample.data.chunks(SECTOR) {
        film.extend_from_slice(pack);
        film.extend(with_other_number(pack));
    }
    film
}

/// The same sound as the second stream of its kind.
fn with_other_number(pack: &[u8]) -> Vec<u8> {
    let mut pack = pack.to_vec();
    // Packs of MPEG-1 have a shorter header.
    let mut place = match pack[PACK.len()] >> 6 {
        _ if !pack.starts_with(&PACK) => 0,
        1 => 14,
        _ => 12,
    };
    while let Some(&[0, 0, 1, code, high, low]) = pack.get(place..).and_then(<[u8]>::first_chunk) {
        match code {
            0xbd => {
                let behind_header = place + 9 + usize::from(pack[place + 8]);
                pack[behind_header] += 1;
            }
            0xc0 => pack[place + 3] += 1,
            _ => {}
        }
        place += 6 + usize::from(u16::from_be_bytes([high, low]));
    }
    pack
}

fn sound(data: &[u8], track: u32) -> Vec<f32> {
    let options = ReaderOptions {
        track: Some(track),
        ..ReaderOptions::default()
    };
    decode(data, &options).unwrap().samples
}

fn verdict(data: &[u8]) -> Verdict {
    check(data, &CheckOptions::default()).unwrap().verdict
}

#[test]
fn lost_frames_become_silent_in_all_streams() {
    for name in ["ac3.vob", "mp2.mpg"] {
        let film = film("mpegps", name);
        assert_eq!(verdict(&film), Verdict::Intact, "{name}");
        let whole = [0, 1].map(|track| sound(&film, track));
        assert!(whole[0] == whole[1], "{name}");
        // One pack of each stream.
        let first = film.len() / SECTOR / 4 * 2;
        let lost = first * SECTOR..(first + 2) * SECTOR;
        let mut unread = film.clone();
        unread[lost.clone()].fill(0);
        let without = [&film[..lost.start], &film[lost.end..]].concat();
        let foreign = [&film[..lost.start], &[0x55; 700], &film[lost.end..]].concat();
        let shorter = [&film[..lost.start + 600], &film[lost.start + 1101..]].concat();
        let mut all = vec![unread, without, foreign];
        if name == "ac3.vob" {
            // Rests of frames of MPEG audio stay when they lie inside of one packet.
            all.push(shorter);
        }
        for damaged in all {
            assert_eq!(verdict(&damaged), Verdict::Damaged, "{name}");
            let mut file = Cursor::new(Vec::new());
            let report = repair(&*damaged, &mut file, &RepairOptions::default()).unwrap();
            assert_eq!(report.outcome, Outcome::Repaired, "{name}: {report:?}");
            let silenced = report.changes.listed().iter();
            let silenced = silenced.filter(|change| change.kind == ChangeKind::Silenced);
            assert_eq!(silenced.count(), 2, "{name}");
            let file = file.into_inner();
            for (track, whole) in (0..).zip(&whole) {
                let found = sound(&file, track);
                // MPEG audio has no checksum, so parts of two frames may pass as one. The times are off by it, as they are in the damaged file.
                let expected = match name {
                    "ac3.vob" => whole.len(),
                    _ => sound(&damaged, track).len(),
                };
                assert_eq!(found.len(), expected, "{name}");
                let same = found
                    .iter()
                    .zip(whole)
                    .filter(|(new, old)| new.to_bits() == old.to_bits())
                    .count();
                assert!(same > whole.len() / 4, "{name}: {same} of {}", whole.len());
            }
        }
    }
}

#[test]
fn lost_pcm_becomes_silent_in_all_streams() {
    for name in ["stereo.vob", "s24_stereo.vob"] {
        let film = film("mpegps_pcm", name);
        assert_eq!(verdict(&film), Verdict::Intact, "{name}");
        let whole = sound(&film, 0);
        let first = film.len() / SECTOR / 4 * 2;
        let lost = first * SECTOR..(first + 2) * SECTOR;
        let mut unread = film.clone();
        unread[lost.clone()].fill(0);
        // The middle of a pack.
        let shorter = [&film[..lost.start + 600], &film[lost.start + 1101..]].concat();
        let foreign = [&film[..lost.start], &[0x55; 700], &film[lost.end..]].concat();
        for (damage, damaged) in [("unread", unread), ("shorter", shorter), ("foreign", foreign)] {
            assert_eq!(verdict(&damaged), Verdict::Damaged, "{name} {damage}");
            let mut file = Cursor::new(Vec::new());
            let report = repair(&*damaged, &mut file, &RepairOptions::default()).unwrap();
            assert_eq!(report.outcome, Outcome::Repaired, "{name} {damage}: {report:?}");
            let file = file.into_inner();
            for track in [0, 1] {
                let found = sound(&file, track);
                assert_eq!(found.len(), whole.len(), "{name} {damage} {track}");
                let other = found
                    .iter()
                    .zip(&whole)
                    .filter(|(new, old)| new.to_bits() != old.to_bits())
                    .count();
                let most = 2 * SECTOR / 2;
                assert!(other <= most, "{name} {damage} {track}: {other} of {}", whole.len());
            }
        }
    }
}

#[test]
fn a_last_packet_that_is_cut_keeps_its_frames() {
    let film = film("mpegps", "ac3.vob");
    let cut = &film[..film.len() / SECTOR / 2 * SECTOR + 1500];
    let mut file = Cursor::new(Vec::new());
    let report = repair(cut, &mut file, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
    let (old, new) = (sound(cut, 0), sound(&file.into_inner(), 0));
    // The last frame is not whole.
    let least = old.len() - 1536 * 2;
    assert!(
        (least..=old.len()).contains(&new.len()),
        "{} of {}",
        new.len(),
        old.len()
    );
    let bits = |samples: &[f32]| {
        samples
            .iter()
            .take(least)
            .map(|sample| sample.to_bits())
            .collect::<Vec<_>>()
    };
    assert_eq!(bits(&new), bits(&old));
}
