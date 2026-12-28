//! Telling the NAL units of a known H.264 stream from other data.

use std::sync::Arc;

use crate::decoders::{
    common::stream_units::{HEADER_BYTES, Slice, UnitKind, is_message},
    h264::{
        bits::{Fields, unescape},
        fault::Fault,
        parameters::{
            ParameterSets,
            picture_set::{PictureSet, numbers},
            sequence::Sequence,
        },
        slice_header::{Parity, SliceHeader},
        units::{UnitType, unit_type},
    },
};

pub struct Recognizer {
    sequences: Vec<Arc<Sequence>>,
    pictures: Vec<Arc<PictureSet>>,
}

impl Recognizer {
    /// From the parameter sets of the stream, `None` when they are not enough.
    pub fn new(units: &[Vec<u8>]) -> Option<Self> {
        let of = |kind| {
            (units.iter())
                .filter_map(|unit| unit.split_first())
                .filter(move |(header, _)| unit_type(**header) == kind)
                .map(|(_, payload)| unescape(payload))
        };
        let mut sets = ParameterSets::default();
        let sequences: Vec<_> = of(UnitType::SequenceSet)
            .filter_map(|payload| sets.add_sequence(&payload).ok())
            .collect();
        let pictures: Vec<_> = of(UnitType::PictureSet)
            .filter_map(|payload| {
                sets.add_picture_set(&payload).ok()?;
                sets.picture_set(numbers(&payload).ok()?.0).ok()
            })
            .collect();
        (!pictures.is_empty()).then_some(Self { sequences, pictures })
    }

    /// What a unit of this length is that begins with `head`, `None` when it cannot be one of this stream.
    pub fn classify(&self, head: &[u8], length: usize) -> Option<UnitKind> {
        const DELIMITER_BYTES: usize = 2;
        let (&header, payload) = head.split_first()?;
        let reference = header >> 5;
        match unit_type(header) {
            UnitType::Slice | UnitType::IdrSlice => self.slice(header, payload),
            UnitType::Message if reference == 0 => is_message(payload, length).then_some(UnitKind::Before),
            UnitType::SequenceSet if reference > 0 && length < HEADER_BYTES => {
                Sequence::parse(&unescape(payload)).ok().map(|_| UnitKind::Before)
            }
            UnitType::PictureSet if reference > 0 && length < HEADER_BYTES => {
                PictureSet::parse(&unescape(payload), self.sequences.first()?)
                    .ok()
                    .map(|_| UnitKind::Before)
            }
            UnitType::Delimiter if reference == 0 && length == DELIMITER_BYTES => Some(UnitKind::Before),
            UnitType::End if reference == 0 && length == 1 => Some(UnitKind::After),
            UnitType::Filler if reference == 0 => {
                let is_filler = payload.iter().filter(|&&byte| byte != u8::MAX).count() <= 1;
                is_filler.then_some(UnitKind::After)
            }
            _ => None,
        }
    }

    fn slice(&self, unit_header: u8, payload: &[u8]) -> Option<UnitKind> {
        const UNKNOWN_SET: Fault = Fault::Invalid("H.264 slice: its parameter sets are missing");
        let payload = unescape(payload);
        let find_set = |id| {
            self.pictures
                .iter()
                .rfind(|set| set.id == id)
                .cloned()
                .ok_or(UNKNOWN_SET)
        };
        let slice = SliceHeader::parse(&mut Fields::new(&payload), unit_header, find_set).ok()?;
        let sequence = slice.sequence();
        if slice.first_macroblock >= sequence.width * sequence.height {
            return None;
        }
        Some(UnitKind::Slice(Slice {
            is_first: slice.first_macroblock == 0,
            is_key: slice.restart.is_some(),
            restarts: slice.restart.is_some(),
            number: slice.frame_num,
            modulus: 1 << sequence.frame_num_bits,
            is_counter: true,
            bottom_field: slice.field.map(|field| field == Parity::Bottom),
        }))
    }
}
