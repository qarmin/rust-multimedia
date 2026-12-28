//! Telling the NAL units of a known HEVC stream from other data.

use crate::decoders::{
    common::stream_units::{HEADER_BYTES, Slice, UnitKind, is_message},
    hevc::{
        picture_set::PictureSet,
        sequence::Sequence,
        slice_header::{Segment, SliceKind},
        unit::{UnitHeader, kind, payload},
    },
};

pub struct Recognizer {
    sequences: Vec<Sequence>,
    pictures: Vec<PictureSet>,
}

impl Recognizer {
    /// From the parameter sets of the stream, `None` when they are not enough.
    pub fn new(units: &[Vec<u8>]) -> Option<Self> {
        let of = |kind: u8| {
            let is_wanted = move |unit: &&Vec<u8>| UnitHeader::parse(unit).is_some_and(|header| header.kind == kind);
            units.iter().filter(is_wanted).map(|unit| payload(unit))
        };
        let sequences: Vec<_> = of(kind::SPS).filter_map(|unit| Sequence::parse(&unit).ok()).collect();
        let pictures: Vec<_> = of(kind::PPS).filter_map(|unit| PictureSet::parse(&unit).ok()).collect();
        (!sequences.is_empty() && !pictures.is_empty()).then_some(Self { sequences, pictures })
    }

    /// What a unit of this length is that begins with `head`, `None` when it cannot be one of this stream.
    pub fn classify(&self, head: &[u8], length: usize) -> Option<UnitKind> {
        classify(&self.sequences, &self.pictures, head, length)
    }
}

fn classify(sequences: &[Sequence], pictures: &[PictureSet], head: &[u8], length: usize) -> Option<UnitKind> {
    const DELIMITER_BYTES: usize = 3;
    let &[first, second, ref payload @ ..] = head else {
        return None;
    };
    // the base layer has a zero in the last bit and in the five highest of the second byte
    if first & 0x81 != 0 || second >> 3 != 0 || second == 0 {
        return None;
    }
    match first >> 1 {
        0..=9 | 16..=21 => {}
        32..=34 if length < HEADER_BYTES => {
            let is_valid = match first >> 1 {
                kind::SPS => Sequence::parse(&self::payload(head)).is_ok(),
                kind::PPS => PictureSet::parse(&self::payload(head)).is_ok(),
                _ => true,
            };
            return is_valid.then_some(UnitKind::Before);
        }
        35 if length == DELIMITER_BYTES => return Some(UnitKind::Before),
        36 | 37 if length == 2 => return Some(UnitKind::After),
        39 => return is_message(payload, length).then_some(UnitKind::Before),
        40 => return is_message(payload, length).then_some(UnitKind::After),
        _ => return None,
    }
    let header = UnitHeader::parse(head)?;
    let is_key = header.is_random_access();
    let payload = self::payload(head);
    pictures.iter().find_map(|set| {
        let sequence = sequences.iter().find(|sequence| sequence.id == set.sequence)?;
        let segment = Segment::parse(&payload, header, sequence, set).ok()?;
        let slice = segment.header.as_ref();
        let is_valid = segment.start.picture_set == set.id
            && (!is_key || slice.is_none_or(|slice| slice.kind == SliceKind::Intra));
        is_valid.then_some(UnitKind::Slice(Slice {
            is_first: segment.start.is_first,
            is_key,
            restarts: is_key && header.kind != kind::CRA,
            number: slice.map_or(0, |slice| slice.order_lsb),
            modulus: 1 << sequence.log2_order_modulus,
            is_counter: false,
            bottom_field: None,
        }))
    })
}
