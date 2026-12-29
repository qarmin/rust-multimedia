//! MPEG-TS as recorded from a network, with the header of RTP in front of every seven packets.

use std::io::Cursor;

use audia::{
    ReaderOptions, Source, StreamSource,
    check::{CheckOptions, Verdict, check},
    decode,
    repair::{Outcome, RepairOptions, repair},
};

use crate::{hostile, samples::samples};

const PACKET_BYTES: usize = 188;
const HEADER_BYTES: usize = 12;
const PACKETS: usize = 7;
const GROUP_BYTES: usize = HEADER_BYTES + PACKETS * PACKET_BYTES;
/// Type of the content in RFC 3551.
const MPEG_TS: u8 = 0x21;
const LAST_OF_FRAME: u8 = 0x80;

fn with_headers(data: &[u8]) -> Vec<u8> {
    let mut recorded = Vec::new();
    for (number, packets) in data.chunks(PACKETS * PACKET_BYTES).enumerate() {
        let kind = MPEG_TS | if number % 3 == 0 { LAST_OF_FRAME } else { 0 };
        recorded.extend([0x80, kind]);
        recorded.extend((number as u16).to_be_bytes());
        recorded.extend([7; HEADER_BYTES - 4]);
        recorded.extend_from_slice(packets);
    }
    recorded
}

fn sound<'a>(source: impl Source + 'a) -> Vec<f32> {
    decode::<f32>(source, &ReaderOptions::default()).unwrap().samples
}

/// `None` for what needs the end of the file.
fn sound_of_stream(data: &[u8]) -> Option<Vec<f32>> {
    let source = StreamSource::new(Cursor::new(data.to_vec()));
    let decoded = decode::<f32>(source, &ReaderOptions::default());
    decoded.ok().map(|decoded| decoded.samples)
}

fn verdict(data: &[u8]) -> Verdict {
    check(data, &CheckOptions::default()).unwrap().verdict
}

#[test]
fn headers_of_rtp_are_left_out() {
    let samples = ["mpegts", "mpegts_latm", "mpegts_opus"].into_iter().flat_map(samples);
    for sample in samples.filter(|sample| sample.name.ends_with(".ts")) {
        let recorded = with_headers(&sample.data);
        let expected = sound(&sample.data[..]);
        assert!(sound(&recorded[..]) == expected, "{}", sample.name);
        assert!(
            sound_of_stream(&recorded) == sound_of_stream(&sample.data),
            "{}",
            sample.name
        );
        assert_eq!(verdict(&recorded), verdict(&sample.data), "{}", sample.name);
    }
}

#[test]
fn damage_between_headers_is_found_and_repaired() {
    let found = samples("mpegts_latm");
    let sample = found.iter().find(|sample| sample.name == "many_units.ts").unwrap();
    let recorded = with_headers(&sample.data);
    let place = recorded.len() / 2 / GROUP_BYTES * GROUP_BYTES;
    let lost_header = [&recorded[..place], &recorded[place + HEADER_BYTES..]].concat();
    assert_eq!(verdict(&lost_header), Verdict::Intact);
    let lost_group = [&recorded[..place], &recorded[place + GROUP_BYTES..]].concat();
    let lost_bytes = [&recorded[..place + 300], &recorded[place + 350..]].concat();
    for damaged in [&lost_group, &lost_bytes] {
        assert_eq!(verdict(damaged), Verdict::Damaged);
        let mut out = Cursor::new(Vec::new());
        let report = repair(&damaged[..], &mut out, &RepairOptions::default()).unwrap();
        assert_eq!(report.outcome, Outcome::Repaired, "{report:?}");
        let repaired = out.into_inner();
        assert_eq!(verdict(&repaired), Verdict::Intact);
        assert_eq!(repaired.len() % PACKET_BYTES, 0, "headers of RTP are left");
        assert_eq!(sound(&repaired[..]).len(), sound(&sample.data[..]).len());
    }
}

#[test]
fn hostile_recordings_are_survived() {
    let found = samples("mpegts_latm");
    let sample = found.iter().find(|sample| sample.name == "aac.ts").unwrap();
    hostile::damage("rtp/aac.ts", &with_headers(&sample.data));
}
