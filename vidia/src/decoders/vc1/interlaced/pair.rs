//! Frames that consist of two pictures, one for each field.

use super::{
    super::{
        Decoded, TABLES, Vc1Decoder,
        compensation::View,
        context::{Context, Target},
        frame::{FrameHeader, Kind},
        header::{Parsed, Sequence, malformed},
        macroblock::References,
        picture::{Picture, PictureReader},
        range,
        reference::{self, Reference},
    },
    field::Fields,
    scaling::Scaling,
};
use crate::decoders::common::blocks::{bits::BitReader, picture::Plane};

/// Puts the lines of a field into the frame.
fn weave(frame: &mut [Plane; 3], field: &[Plane; 3], parity: usize) {
    for (frame, field) in frame.iter_mut().zip(field) {
        let lines = frame.samples.chunks_exact_mut(frame.width.max(1));
        let own = lines.skip(parity).step_by(2);
        for (to, from) in own.zip(field.samples.chunks_exact(field.width.max(1))) {
            to.copy_from_slice(from);
        }
    }
}

fn view_field<'r>(reference: Option<&'r Reference>, sequence: &Sequence, parity: usize) -> Option<View<'r>> {
    reference.map(|reference| reference.field(sequence, parity))
}

/// Distances of a field to its reference frames.
fn distances(header: &FrameHeader, kind: Kind, future: Option<&Reference>) -> [u32; 2] {
    if kind != Kind::Bidirectional {
        return [header.reference_distance; 2];
    }
    let whole = future.map_or(0, |future| future.distance);
    let forward = (header.fraction.scale() as u32 * whole) >> 8;
    [forward, whole.saturating_sub(forward + 1)]
}

/// The first field of a frame, which the second one refers to.
struct First {
    planes: [Plane; 3],
    parity: usize,
    /// The second one changed its brightness.
    is_changed: bool,
}

impl Vc1Decoder {
    pub(in crate::decoders::vc1) fn decode_fields(
        &mut self,
        context: &Context<'_>,
        bits: BitReader<'_>,
        header: &mut FrameHeader,
        kinds: [Kind; 2],
    ) -> Parsed<()> {
        let (columns, rows) = reference::macroblocks(context.sequence, false);
        let size = (columns, rows / 2);
        let parts = context.parts;
        let second = parts.iter().skip(1).position(|part| !part.is_slice).map(|at| at + 1);
        let end = second.unwrap_or(parts.len());
        let mut frame = Decoded {
            planes: reference::new_planes((columns, rows), !self.only_checks),
            error: None,
        };
        let mut motion = [Vec::new(), Vec::new()];
        let mut first: Option<First> = None;
        let second_bits = second.map(|at| (BitReader::new(&parts[at].data), at..parts.len()));
        for ((mut bits, range), kind) in [Some((bits, 0..end)), second_bits].into_iter().flatten().zip(kinds) {
            let parity = usize::from(header.bottom_first != first.is_some());
            let picture = PictureReader {
                bits: &mut bits,
                tables: &TABLES,
                sequence: context.sequence,
                tools: context.tools,
                size,
            }
            .read(header, kind);
            let picture = match (picture, &first) {
                (Ok(picture), _) => picture,
                (Err(error), None) => return Err(error),
                (Err(error), Some(first)) => {
                    // the lines of the first field stand for those of the second one
                    weave(&mut frame.planes, &first.planes, parity);
                    frame.error = frame.error.or(Some(error));
                    break;
                }
            };
            self.rounds_down = header.rounds_down.unwrap_or(self.rounds_down);
            self.change_fields(&picture, first.as_mut());
            let field = self.decode_field(context, bits, header, &picture, (parity, first.as_ref()), range);
            weave(&mut frame.planes, &field.planes, parity);
            frame.error = frame.error.or(field.error);
            let is_half = picture.motion_mode.is_half();
            motion[parity].clone_from(&self.work.motion[0].blocks);
            for motion in motion[parity].iter_mut().filter(|_| is_half) {
                motion.vector = motion.vector.map(|value| value * 2);
            }
            if first.is_none() {
                first = Some(First {
                    planes: field.planes,
                    parity,
                    is_changed: false,
                });
            }
        }
        if second.is_none() {
            frame.error = frame
                .error
                .or_else(|| malformed::<()>("second field of a VC-1 picture").err());
        }
        let is_reference = kinds[0].is_reference();
        let result = self.finish(context, header, frame, is_reference, Some(motion));
        if let (Some(reference), Some(first)) = (&mut self.references[1], first)
            && is_reference
            && first.is_changed
        {
            weave(&mut reference.planes, &first.planes, first.parity);
        }
        result
    }

    /// Changes the brightness of the fields that the next one refers to.
    fn change_fields(&mut self, picture: &Picture, mut first: Option<&mut First>) {
        for (parity, intensity) in picture.intensities.into_iter().enumerate() {
            let Some(intensity) = intensity else {
                continue;
            };
            if let Some(first) = first.as_mut().filter(|first| first.parity == parity) {
                range::change_intensity(&mut first.planes, intensity, (0, 1));
                first.is_changed = true;
            } else if let Some(reference) = &mut self.references[1] {
                range::change_intensity(&mut reference.planes, intensity, (parity, 2));
            }
        }
    }

    fn decode_field(
        &mut self,
        context: &Context<'_>,
        bits: BitReader<'_>,
        header: &FrameHeader,
        picture: &Picture,
        (parity, first): (usize, Option<&First>),
        range: std::ops::Range<usize>,
    ) -> Decoded {
        let (columns, rows) = reference::macroblocks(context.sequence, false);
        let size = (columns, rows / 2);
        let mut planes = reference::new_planes(size, !self.only_checks);
        let is_bidirectional = picture.kind == Kind::Bidirectional;
        let [older, newest] = &self.references;
        let (past, future) = if is_bidirectional {
            (older, newest.as_ref())
        } else {
            (newest, None)
        };
        let other = 1 - parity;
        let in_past = first.map_or_else(
            || view_field(past.as_ref(), context.sequence, other),
            |first| {
                Some(View {
                    planes: &first.planes,
                    size: (context.sequence.width as usize, context.sequence.height as usize / 2),
                    first: 0,
                    step: 1,
                    keeps_parity: false,
                })
            },
        );
        let distances = distances(header, picture.kind, future);
        let fields = Fields {
            views: [
                [view_field(past.as_ref(), context.sequence, parity), in_past],
                [parity, other].map(|parity| view_field(future, context.sequence, parity)),
            ],
            is_bottom: parity == 1,
            scaling: [false, true]
                .map(|is_backward| Scaling::new(first.is_some(), is_backward, distances[usize::from(is_backward)])),
            co_located: future.map_or(&[], |future| &future.motion[parity]),
        };
        let references = References {
            fields: Some(&fields),
            ..References::default()
        };
        let target = Target {
            work: &mut self.work,
            planes: &mut planes,
            size,
            rounds_down: self.rounds_down,
        };
        let error = context.decode(bits, header, picture, references, target, range).err();
        if error.is_some()
            && let Some(reference) = newest
        {
            reference.conceal(&mut planes, &self.work, size, (parity, 2));
        }
        Decoded { planes, error }
    }
}
