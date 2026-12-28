//! Ogg with a stream that only describes the others, as `oggmux skeleton=true` of GStreamer writes it.

use std::{io::Cursor, time::Duration};

use audia::{
    check::{CheckOptions, Verdict, check},
    cut::{CutOptions, cut},
    repair::RepairOptions,
};

use crate::ogg_damage::{HEADER_BYTES, checksum, damage, decoded, file, pages, repaired};

const FIRST: u8 = 2;
const LAST: u8 = 4;
const SERIAL: u32 = 0x5ce1_e704;

fn skeleton_page(flags: u8, sequence: u32, packet: &[u8]) -> Vec<u8> {
    let mut page = b"OggS\0".to_vec();
    page.push(flags);
    page.extend([0; 8]);
    page.extend(SERIAL.to_le_bytes());
    page.extend(sequence.to_le_bytes());
    page.extend([0; 4]);
    page.extend([1, packet.len() as u8]);
    assert_eq!(page.len(), HEADER_BYTES + 1);
    page.extend(packet);
    let sum = checksum(&page).to_le_bytes();
    page[22..26].copy_from_slice(&sum);
    page
}

fn with_skeleton(whole: &[u8]) -> Vec<u8> {
    let (first, rest) = whole.split_at(pages(whole)[0].end);
    [
        &skeleton_page(FIRST, 0, &[&b"fishead\0"[..], &[0; 56]].concat()),
        first,
        &skeleton_page(0, 1, &[&b"fisbone\0"[..], &[0; 44]].concat()),
        &skeleton_page(LAST, 2, &[]),
        rest,
    ]
    .concat()
}

#[test]
fn a_new_file_has_only_the_sound() {
    for (directory, name) in [
        ("vorbis", "q5_stereo.ogg"),
        ("opus", "wide_stereo.opus"),
        ("oggflac", "s16_stereo.oga"),
    ] {
        let whole = file(directory, name);
        let described = with_skeleton(&whole);
        assert_eq!(decoded(&described), decoded(&whole), "{name}");
        let part = |file: &[u8]| {
            let mut part = Cursor::new(Vec::new());
            let options = CutOptions {
                start: Duration::from_millis(100),
                ..CutOptions::default()
            };
            cut(file, &mut part, &options).unwrap();
            part.into_inner()
        };
        assert!(part(&described) == part(&whole), "{name}");

        let damaged = |mut file: Vec<u8>| {
            let pages = pages(&file);
            damage(&mut file, &pages[pages.len() - 3]);
            repaired(&file, &RepairOptions::default()).0
        };
        let new = damaged(described);
        assert_eq!(decoded(&new), decoded(&damaged(whole)), "{name}");
        let report = check(new.as_slice(), &CheckOptions::default()).unwrap();
        assert_eq!(report.verdict, Verdict::Intact, "{name}: {report:?}");
    }
}
