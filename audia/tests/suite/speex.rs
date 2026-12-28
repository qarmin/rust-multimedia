//! Speex: its messages and layers, damaged packets, tags and repair.

use std::{borrow::Cow, io::Cursor};

use audia::{
    Control, ErrorKind, ReaderOptions,
    check::{CheckOptions, Report, Verdict, check},
    codecs, containers, hash,
    media::{Codec, Packet, TimeBase, Track, TrackLabel, Trim},
    probe,
    repair::{ChangeKind, Outcome, RepairOptions, repair},
    samples::{AudioBuffer, Channels, SampleFormat},
    tags::{self, TagEdit, TagKey, TagOptions},
};

use crate::samples::{SPEEX, samples};

const FRAME: usize = 160;
/// Of the narrow form, with the bits of its number in the header.
const NARROW: (u32, u32) = (8000, 0);
const WIDE: (u32, u32) = (16_000, 1);

fn data_of(name: &str) -> Vec<u8> {
    let found = samples(SPEEX).into_iter().find(|sample| sample.name == name);
    found.unwrap_or_else(|| panic!("no sample {name}")).data
}

fn checked(file: &[u8]) -> Report {
    check(file, &CheckOptions::default()).unwrap()
}

/// Places and bytes of all packets.
fn packets(data: &[u8]) -> Vec<(usize, Vec<u8>)> {
    let mut demuxer = containers::open(data, &Control::default()).unwrap();
    let mut packets = Vec::new();
    while let Some(packet) = demuxer.next_packet().unwrap() {
        packets.push((packet.offset as usize, packet.data.to_vec()));
    }
    packets
}

/// The first packet of a stream.
fn head((sample_rate, layers): (u32, u32), frames: u32) -> Vec<u8> {
    const VERSION: u32 = 4;
    let mut head = b"Speex   ".to_vec();
    head.resize(28, 0);
    let samples = (FRAME as u32) << layers;
    for number in [
        1,
        80,
        sample_rate,
        layers,
        VERSION,
        1,
        u32::MAX,
        samples,
        0,
        frames,
        0,
        0,
        0,
    ] {
        head.extend(number.to_le_bytes());
    }
    head
}

/// The sound of every packet, or what kind of error it gives.
fn decoded(codec_config: Vec<u8>, packets: &[Vec<u8>]) -> Vec<Result<Vec<f32>, ErrorKind>> {
    let sample_rate = 8000;
    let track = Track {
        id: 0,
        codec: Codec::Speex,
        sample_rate,
        channels: Channels::new(1),
        sample_format: SampleFormat::F32,
        time_base: TimeBase::of_samples(sample_rate),
        samples: None,
        label: TrackLabel::NONE,
        coded_bytes: None,
        codec_config,
    };
    let mut decoder = codecs::open(&track, &Control::default()).unwrap();
    let mut out = AudioBuffer::default();
    let mut decode = |data: &Vec<u8>| {
        let packet = Packet {
            track: 0,
            offset: 0,
            time: None,
            duration: None,
            trim: Trim::default(),
            new_track: None,
            data: Cow::Borrowed(data),
        };
        decoder.decode(&packet, &mut out).map_err(|error| error.kind())?;
        let mut bytes = Vec::new();
        out.write_bytes(&mut bytes);
        Ok(bytes
            .as_chunks()
            .0
            .iter()
            .map(|&value| f32::from_le_bytes(value))
            .collect())
    };
    packets.iter().map(&mut decode).collect()
}

fn bits_of(data: &[u8]) -> String {
    first_bits(data, data.len() * 8)
}

fn first_bits(data: &[u8], count: usize) -> String {
    let bits = data
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |shift| byte >> shift & 1));
    bits.take(count).map(|bit| char::from(b'0' + bit)).collect()
}

fn from_bits(bits: &str) -> Vec<u8> {
    let bits: Vec<_> = bits.bytes().map(|bit| bit - b'0').collect();
    let byte = |bits: &[u8]| bits.iter().fold(0, |byte, bit| byte << 1 | bit) << (8 - bits.len());
    bits.chunks(8).map(byte).collect()
}

#[test]
fn messages_do_not_change_the_sound() {
    let packets: Vec<_> = packets(&data_of("narrow_q5.spx"))
        .into_iter()
        .map(|(_, data)| data)
        .collect();
    let plain = decoded(head(NARROW, 1), &packets);
    assert!(
        plain
            .iter()
            .all(|sound| sound.as_ref().is_ok_and(|sound| sound.len() == FRAME))
    );
    let lengths = [1, 1, 4, 4, 4, 4, 4, 4, 8, 8, 16, 16, 32, 32, 64, 64];
    let mut messages: Vec<_> = (0..16)
        .zip(lengths)
        .map(|(number, len)| format!("01110{number:04b}{}", "1".repeat(len)))
        .collect();
    // Of an application, with three bytes.
    messages.push(format!("011010011{}", "1".repeat(5 + 3 * 8)));
    messages.push(messages.concat());
    for message in messages {
        let with_message: Vec<_> = packets
            .iter()
            .map(|data| from_bits(&(message.clone() + &bits_of(data))))
            .collect();
        assert!(decoded(head(NARROW, 1), &with_message) == plain, "{message}");
    }
}

/// What the wide form has on top is left out by a decoder of the narrow one.
#[test]
fn layers_above_the_narrow_band_are_skipped() {
    let packets: Vec<_> = packets(&data_of("wide_q10.spx"))
        .into_iter()
        .map(|(_, data)| data)
        .collect();
    let joined: Vec<_> = packets
        .as_chunks::<2>()
        .0
        .iter()
        .map(|[first, second]| {
            const FRAME_BITS: usize = 492 + 352;
            from_bits(&(first_bits(first, FRAME_BITS) + &first_bits(second, FRAME_BITS)))
        })
        .collect();
    let single: Vec<f32> = decoded(head(NARROW, 1), &packets)
        .into_iter()
        .flat_map(Result::unwrap)
        .collect();
    let pairs: Vec<f32> = decoded(head(NARROW, 2), &joined)
        .into_iter()
        .flat_map(Result::unwrap)
        .collect();
    assert_eq!(single.len(), packets.len() * FRAME);
    assert_eq!(single, pairs);
    assert!(single.iter().any(|sample| sample.abs() > 0.1));
}

#[test]
fn a_packet_without_all_frames_is_as_long_as_the_others() {
    const END: &str = "01111";
    let (_, packet) = packets(&data_of("wide_q5.spx")).swap_remove(3);
    let bits = first_bits(&packet, 300 + 36) + END;
    for (bits, frames) in [(bits.as_str(), 3), (END, 2), ("", 1)] {
        let sound = decoded(head(WIDE, frames), &[from_bits(bits)]).remove(0).unwrap();
        assert_eq!(sound.len(), 2 * FRAME * frames as usize);
    }
    // Without a description the packet tells how many there are.
    let twice = from_bits(&(first_bits(&packet, 300 + 36).repeat(2) + END));
    assert_eq!(decoded(Vec::new(), &[twice]).remove(0).unwrap().len(), 4 * FRAME);
}

#[test]
fn impossible_packets_are_damaged() {
    let (_, packet) = packets(&data_of("wide_q9.spx")).swap_remove(5);
    let low = first_bits(&packet, 364);
    let bad = [
        ("a mode that does not exist", "01001".to_owned() + &"0".repeat(80)),
        ("the end is missing", first_bits(&packet, 300)),
        ("a layer that does not exist", low.clone() + "1111" + &"0".repeat(80)),
        ("three layers", "1000".repeat(3) + &low),
        ("a message without an end", "011101111".to_owned()),
    ];
    for (what, bits) in bad {
        let found = decoded(head(WIDE, 1), &[packet.clone(), from_bits(&bits), packet.clone()]);
        assert_eq!(found[1], Err(ErrorKind::Damaged), "{what}");
        assert_eq!(
            found[2],
            decoded(head(WIDE, 1), std::slice::from_ref(&packet))[0],
            "{what}"
        );
    }
}

#[test]
fn length_and_tags_are_read_and_written() {
    let data = data_of("long_pages.spx");
    assert_eq!(checked(&data).verdict, Verdict::Intact);
    let title = |data: &[u8]| {
        let found = tags::read(data, &TagOptions::default()).unwrap();
        found.get(&TagKey::Title).map(ToOwned::to_owned)
    };
    assert_eq!(title(&data).as_deref(), Some("a title"));

    let edit = TagEdit::default().set(
        TagKey::Title,
        "another one, which is far longer than the first title was",
    );
    let plan = tags::plan(&*data, &edit, &Control::default()).unwrap();
    let mut tagged = Cursor::new(Vec::new());
    plan.write(&*data, &mut tagged, &Control::default()).unwrap();
    let tagged = tagged.into_inner();
    assert!(title(&tagged).unwrap().starts_with("another one"));
    let hash = |data: &[u8]| hash::coded(data, &ReaderOptions::default()).unwrap().hash;
    assert_eq!(hash(&tagged), hash(&data));
}

#[test]
fn damaged_pages_are_found_and_filled() {
    let data = data_of("long_pages.spx");
    let samples = |data: &[u8]| probe(data, &Control::default()).unwrap().tracks[0].samples;
    let (offset, _) = packets(&data)[30];
    let mut damaged = data.clone();
    // More than the checksum of a page can correct.
    for (byte, wrong) in damaged[offset..].iter_mut().step_by(5).zip([0x20, 0x11, 0x7e]) {
        *byte ^= wrong;
    }
    assert_eq!(checked(&damaged).verdict, Verdict::Damaged);
    let mut new = Cursor::new(Vec::new());
    let report = repair(&*damaged, &mut new, &RepairOptions::default()).unwrap();
    let new = new.into_inner();
    assert_eq!(report.outcome, Outcome::Repaired);
    let kinds: Vec<_> = report.changes.listed().iter().map(|change| change.kind).collect();
    assert_eq!(kinds, [ChangeKind::Silenced]);
    assert_eq!(checked(&new).verdict, Verdict::Intact, "{report:?}");
    assert_eq!(samples(&new), samples(&data));
    assert_eq!(packets(&new).len(), packets(&data).len());
}
