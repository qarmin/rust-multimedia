//! Pages of Ogg that are numbered or cut in another way than usual.
#![cfg(all(feature = "edit", feature = "check", feature = "containers", feature = "codecs"))]

use std::{fs, time::Duration};

use vidia::{
    Control, Error,
    check::{CheckOptions, Verdict, check},
    edit::{TrimOptions, trim},
};

use crate::support::corpus;

const HEADER: usize = 27;

fn read(name: &str) -> Vec<u8> {
    fs::read(corpus().join(name)).unwrap()
}

fn length_of_page(page: &[u8]) -> usize {
    let count = usize::from(page[HEADER - 1]);
    let sizes = &page[HEADER..HEADER + count];
    HEADER + count + sizes.iter().map(|&size| usize::from(size)).sum::<usize>()
}

fn set_checksum(page: &mut [u8]) {
    const PLACE: std::ops::Range<usize> = 22..26;
    page[PLACE].fill(0);
    let sum = page.iter().fold(0_u32, |sum, &byte| {
        (0..8).fold(sum ^ u32::from(byte) << 24, |sum, _| {
            (sum << 1) ^ if sum >> 31 == 1 { 0x04C1_1DB7 } else { 0 }
        })
    });
    page[PLACE].copy_from_slice(&sum.to_le_bytes());
}

fn verdict(data: &[u8]) -> Verdict {
    check(data, &CheckOptions::default()).unwrap().verdict
}

/// Only the position of the last page tells how long the last packet of sound is, which may be longer than others.
#[test]
fn sound_of_ogg_keeps_its_end() {
    const MAGIC: &[u8] = b"OggS\0";
    const SERIAL: u32 = 1;
    const LATER: u64 = 200;
    let last_page = |data: &[u8]| {
        let is_sound = |&at: &usize| data[at..].starts_with(MAGIC) && data[at + 14..at + 18] == SERIAL.to_le_bytes();
        (0..data.len() - 27).rev().find(is_sound).unwrap()
    };
    let end = |data: &[u8]| {
        let at = last_page(data) + 6;
        u64::from_le_bytes(data[at..at + 8].try_into().unwrap())
    };
    let mut data = read("remux/vorbis_opus.ogv");
    let start = last_page(&data);
    let later = end(&data) + LATER;
    let length = length_of_page(&data[start..]);
    let page = &mut data[start..start + length];
    page[6..14].copy_from_slice(&later.to_le_bytes());
    set_checksum(page);
    let mut copy = Vec::new();
    let options = TrimOptions::keep([Duration::ZERO..Duration::MAX]);
    let trimmed = trim(&data, &options).unwrap();
    trimmed.write_to(&mut copy, &Control::default()).unwrap();
    assert_eq!(verdict(&copy), Verdict::Intact);
    assert_eq!(end(&copy), later);
}

/// `oggmux` of GStreamer leaves out a number where another source begins, although every picture is there.
#[test]
fn a_number_of_a_page_that_is_left_out_is_no_damage() {
    const NUMBER: std::ops::Range<usize> = 18..22;
    const FIRST_LATER: usize = 6;
    const SERIAL: std::ops::Range<usize> = 14..18;
    let data = read("ogg/vp8.ogg");
    let mut pages = Vec::new();
    let mut rest = &data[..];
    while !rest.is_empty() {
        let (page, next) = rest.split_at(length_of_page(rest));
        pages.push(page.to_vec());
        rest = next;
    }
    assert!(pages.len() > FIRST_LATER + 2);
    let later = |pages: &[Vec<u8>]| {
        let mut pages = pages.to_vec();
        let video = pages[0][SERIAL].to_vec();
        for page in pages.iter_mut().skip(FIRST_LATER).filter(|page| page[SERIAL] == video) {
            let number = u32::from_le_bytes(page[NUMBER].try_into().unwrap()) + 1;
            page[NUMBER].copy_from_slice(&number.to_le_bytes());
            set_checksum(page);
        }
        pages.concat()
    };
    assert_eq!(verdict(&data), Verdict::Intact);
    assert_eq!(verdict(&later(&pages)), Verdict::Intact);
    pages.remove(FIRST_LATER);
    assert_eq!(verdict(&pages.concat()), Verdict::Damaged);
}

/// Pictures of another codec cannot follow in the same track, so nobody may believe that they were checked or copied.
#[test]
fn a_chain_with_another_codec_is_not_intact() {
    let (theora, vp8) = (read("ogg/theora.ogv"), read("ogg/vp8.ogg"));
    let same = [&vp8[..], &vp8].concat();
    assert_eq!(verdict(&same), Verdict::Intact);
    for chain in [[&theora[..], &vp8].concat(), [&vp8[..], &theora].concat()] {
        assert_eq!(verdict(&chain), Verdict::Unsupported);
        let copy = trim(&chain, &TrimOptions::keep([Duration::ZERO..Duration::MAX]));
        assert!(matches!(copy, Err(Error::Unsupported(_))));
    }
}
