//! What the parameter sets and slices of H.264 tell about the order.

use std::sync::Arc;

use super::{
    super::{
        cycle::Told,
        h264_sequence::{Counting, H264Sequence},
        sets::{golomb, messages, signed_golomb, unescaped},
    },
    Field, Identity, Sequence, Settings, Slice, Stream,
    marking::{self, Marking},
};
use crate::{decoders::common::bit_reader::BitReader, media::Scanning};

impl Stream {
    /// ITU-T H.264 sections 7.3.2.1.1, 7.3.2.2 and 7.3.3.
    pub(super) fn read_h264(&mut self, unit: &[u8]) -> Option<Slice> {
        const SLICE: u8 = 1;
        const FIRST_PARTITION: u8 = 2;
        const RESTART: u8 = 5;
        const MESSAGES: u8 = 6;
        const TIMING_MESSAGE: usize = 1;
        const SEQUENCE: u8 = 7;
        const SETTINGS: u8 = 8;
        let (&header, rest) = unit.split_first()?;
        match header & 0x1F {
            SEQUENCE => {
                let (number, sequence) = h264_sequence(rest)?;
                self.sequences.insert(number, sequence);
                None
            }
            SETTINGS => {
                let bytes = unescaped(rest);
                let mut reader = BitReader::new(&bytes);
                let number = golomb(&mut reader);
                let sequence = golomb(&mut reader);
                let _has_arithmetic_coder = reader.flag();
                let settings = Settings {
                    sequence,
                    tells_output: false,
                    extra_bits: 0,
                    tells_bottom: reader.flag(),
                    marking: Marking::read(&mut reader),
                };
                self.settings.insert(number, settings);
                None
            }
            MESSAGES if self.sequences.values().any(|sequence| sequence.timing.is_some()) => {
                let unit = unescaped(rest);
                let timing = messages(&unit).find(|&(kind, _)| kind == TIMING_MESSAGE);
                if let Some((_, message)) = timing {
                    self.timing_message = Some(message.to_vec());
                }
                None
            }
            kind @ (SLICE | FIRST_PARTITION | RESTART) => {
                let timing_message = self.timing_message.take();
                let bytes = unescaped(rest.get(..marking::MOST_BYTES).unwrap_or(rest));
                let mut reader = BitReader::new(&bytes);
                let (_first_block, slice_kind) = (golomb(&mut reader), golomb(&mut reader));
                let settings = self.settings.get(&golomb(&mut reader))?;
                let sequence = self.sequences.get(&settings.sequence)?;
                reader.skip(if sequence.has_separate_planes { 2 } else { 0 });
                let is_reference = header >> 5 & 3 != 0;
                let frame_number = reader.read(sequence.frame_number_bits);
                let is_field = sequence.may_have_fields && reader.flag();
                let field = is_field.then(|| Field {
                    frame_number,
                    is_bottom: reader.flag(),
                    is_reference,
                });
                let restart = (kind == RESTART).then(|| golomb(&mut reader));
                let count = sequence.count_bits.map(|bits| (reader.read(bits), bits));
                let bottom_later = if count.is_some() && settings.tells_bottom && field.is_none() {
                    signed_golomb(&mut reader)
                } else {
                    0
                };
                let timing = sequence.timing.zip(timing_message);
                let fields_shown = timing
                    .as_ref()
                    .and_then(|(timing, message)| timing.fields_shown(message));
                let scanning = match field {
                    _ if !sequence.may_have_fields => Some(Scanning::Progressive),
                    Some(field) => Some(Scanning::Interlaced {
                        top_first: Some(!field.is_bottom),
                    }),
                    None if bottom_later != 0 => Some(Scanning::Interlaced {
                        top_first: Some(bottom_later > 0),
                    }),
                    None => timing.and_then(|(timing, message)| timing.scanning(&message)),
                };
                let in_cycle = sequence.cycle.clone().map(|cycle| {
                    let delta = if cycle.has_deltas {
                        signed_golomb(&mut reader)
                    } else {
                        0
                    };
                    let told = Told {
                        frame_number,
                        numbers: 1 << sequence.frame_number_bits,
                        delta,
                        is_reference,
                        is_bottom: field.is_some_and(|field| field.is_bottom),
                    };
                    (cycle, told)
                });
                if in_cycle.as_ref().is_some_and(|(cycle, _)| cycle.has_deltas) && settings.tells_bottom && !is_field {
                    let _of_bottom = signed_golomb(&mut reader);
                }
                let is_overread = reader.is_overread();
                let marking = settings.marking.filter(|_| is_reference && kind != RESTART);
                let starts_anew =
                    marking.is_some_and(|marking| marking.forgets_all(&mut reader, slice_kind, sequence.has_chroma));
                let identity = Identity {
                    sequence: settings.sequence,
                    frame_number,
                    field,
                    is_reference,
                    restart,
                    count: count.map(|(count, _)| count),
                    count_difference: in_cycle.as_ref().map_or(bottom_later, |(_, told)| told.delta),
                };
                (!is_overread).then_some(Slice {
                    restarts: kind == RESTART,
                    // the earlier field of a frame gets the count 0
                    starts_at: starts_anew.then(|| (-bottom_later).max(0)),
                    is_reference,
                    count,
                    in_cycle,
                    field,
                    scanning,
                    has_only_frames: !sequence.may_have_fields,
                    fields_shown,
                    identity,
                })
            }
            _ => None,
        }
    }
}

fn h264_sequence(unit: &[u8]) -> Option<(u32, Sequence)> {
    let read = H264Sequence::read(unit)?;
    let (count_bits, cycle) = match read.counting {
        Counting::Told(bits) => (Some(bits), None),
        Counting::ByCycle(cycle) => (None, Some(Arc::new(cycle))),
        Counting::AsDecoded => (None, None),
    };
    let sequence = Sequence {
        has_separate_planes: read.has_separate_planes,
        has_chroma: read.chroma != 0 && !read.has_separate_planes,
        frame_number_bits: read.frame_number_bits,
        may_have_fields: read.may_have_fields,
        count_bits,
        cycle,
        timing: read.timing,
    };
    Some((read.number, sequence))
}
