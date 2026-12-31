//! Decoding the slices of one picture into its samples.

mod canvas;
mod deblock;
mod direct;
mod inter;
mod intra;
mod macroblock;
mod motion;
mod neighbours;
mod partitions;
mod references;
mod residual;
mod slice;
mod switching;

use std::sync::Arc;

pub(crate) use self::canvas::Canvas;
use self::{
    canvas::{Info, Kind, SliceFilter},
    references::{BufferList, ReferenceTables, View},
    slice::{SliceContext, SliceDecoder},
};
use crate::decoders::{
    common::{Shade, arithmetic_writer::Cut, media::Chroma, unknown_sample},
    h264::{
        bits::payload_bits,
        entropy::{
            Entropy,
            cabac::Cabac,
            cavlc::{Cavlc, MISSING, PartitionedCavlc},
        },
        fault::{Fault, Result},
        order::Orders,
        parameters::picture_set::PictureSet,
        picture::{FrameBuffer, Layout, Motion, Picture, Sample, Samples},
        references::lists::{Listed, Presence},
        slice_header::{Filter, Parity, SliceHeader},
    },
};

pub(crate) struct CodedSlice {
    pub(crate) header: SliceHeader,
    /// Without the escapes.
    pub(crate) payload: Vec<u8>,
    /// Bit where the macroblocks begin.
    pub(crate) position: usize,
    /// `None` when the coefficients are among the macroblocks.
    pub(crate) partitions: Option<Partitions>,
    /// Place of the unit in the file.
    pub(crate) offset: u64,
    /// With a picture everywhere.
    pub(crate) lists: [BufferList; 2],
    /// The whole unit as it came, only for hardware.
    pub(crate) unit: Vec<u8>,
    /// Its skipped macroblocks are not predicted but filled.
    pub(crate) shade: Option<Shade>,
}

/// The coefficients of a slice that has them in units of their own, clause 7.4.2.9.
pub(crate) struct Partitions {
    /// `slice_id`
    pub(crate) number: u32,
    /// Of intra and of inter macroblocks. A slice without any has no such unit.
    pub(crate) intra: Option<Partition>,
    pub(crate) inter: Option<Partition>,
}

impl Partitions {
    pub(crate) const fn of_slice(number: u32) -> Self {
        Self {
            number,
            intra: None,
            inter: None,
        }
    }
}

pub(crate) struct Partition {
    /// Without the escapes.
    pub(crate) payload: Vec<u8>,
    /// Bit where the coefficients begin.
    pub(crate) position: usize,
}

/// How much a decoder forgives.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Rules {
    /// x264 before version 151 chose other contexts in 4:4:4.
    pub(crate) follows_old_encoder: bool,
    /// See [`Constraint::LikeX264`](neighbours::Constraint::LikeX264).
    pub(crate) follows_x264: bool,
    /// Lost reference pictures are damage. They are not where a recording begins between two key pictures.
    pub(crate) needs_references: bool,
    /// Only the first fault is of interest, not the picture.
    pub(crate) stops_at_fault: bool,
    /// Only faults are of interest: everything is read, but no samples are made.
    pub(crate) has_no_samples: bool,
    /// Nothing smooths the edges of blocks, so that they show wrong parameters.
    pub(crate) leaves_out_filter: bool,
    /// Of samples that nothing tells, instead of grey.
    pub(crate) unknown: Option<Shade>,
}

/// A frame or a field with all its slices.
pub(crate) struct CodedPicture {
    pub(crate) buffer: Arc<FrameBuffer>,
    pub(crate) field: Option<Parity>,
    pub(crate) orders: Orders,
    pub(crate) slices: Vec<CodedSlice>,
    /// Shown where the picture has no macroblocks.
    pub(crate) substitute: Option<Arc<FrameBuffer>>,
    pub(crate) rules: Rules,
    pub(crate) offset: u64,
}

/// Memory that is reused from picture to picture.
#[derive(Default)]
pub(crate) struct Workspace {
    narrow: Option<Box<Canvas<u8>>>,
    wide: Option<Box<Canvas<u16>>>,
}

/// Nobody may wait for rows of a picture whose decoding broke off, also not after a panic.
struct FillAtEnd<'a, S: Sample>(&'a Picture<S>);

impl<S: Sample> Drop for FillAtEnd<'_, S> {
    fn drop(&mut self) {
        self.0.fill(None);
    }
}

pub(crate) type LocatedFault = (Fault, u64);

/// Contexts tell whether 8x8 blocks of any plane have coefficients.
fn has_flags_of_large(set: &PictureSet) -> bool {
    set.sequence.format.coded_chroma() == Chroma::Yuv444
}

const NO_REFERENCE: Fault = Fault::Invalid("H.264 reference picture is missing");

impl CodedPicture {
    pub(crate) fn decode(&self, workspace: &mut Workspace) -> Result<(), LocatedFault> {
        let result = match &self.buffer.samples {
            Samples::Narrow(components) => {
                let canvas = workspace.narrow.get_or_insert_with(|| Box::new(Canvas::new()));
                self.decode_components(components, canvas)
            }
            Samples::Wide(components) => {
                let canvas = workspace.wide.get_or_insert_with(|| Box::new(Canvas::new()));
                self.decode_components(components, canvas)
            }
        };
        if result.is_err() {
            self.buffer.mark_damaged();
        }
        result
    }

    fn decode_components<S: Sample>(
        &self,
        components: &[Layout<S>],
        canvas: &mut Canvas<S>,
    ) -> Result<(), LocatedFault> {
        let pictures = components.iter().map(|layout| match (layout, self.field) {
            (Layout::Frame(picture), _) => picture,
            (Layout::Fields(fields), field) => &fields[field.map_or(0, |field| field as usize)],
        });
        let pictures: Vec<_> = pictures.collect();
        // all of them, before anything can go wrong
        let _guards: Vec<_> = pictures.iter().map(|picture| FillAtEnd(picture)).collect();
        let mut result = Ok(());
        for (component, picture) in pictures.into_iter().enumerate() {
            let of_component = self.decode_component(component, picture, canvas);
            if self.rules.stops_at_fault {
                of_component?;
            } else {
                result = result.and(of_component);
            }
        }
        result
    }

    fn decode_component<S: Sample>(
        &self,
        component: usize,
        target: &Picture<S>,
        canvas: &mut Canvas<S>,
    ) -> Result<(), LocatedFault> {
        canvas.begin(target.shape, self.field.is_some(), !self.rules.has_no_samples);
        let first = self.decode_slices(component, target, canvas);
        if !canvas.is_whole() {
            self.buffer.lose(canvas, self.field);
            if !self.rules.stops_at_fault {
                self.replace_missing(component, canvas);
                deblock::advance(canvas, target);
            }
        }
        first
    }

    fn decode_slices<S: Sample>(
        &self,
        component: usize,
        target: &Picture<S>,
        canvas: &mut Canvas<S>,
    ) -> Result<(), LocatedFault> {
        let mut first = None;
        for slice in self
            .slices
            .iter()
            .filter(|slice| slice.header.colour_plane as usize == component)
        {
            if let Err(fault) = self.decode_slice(slice, component, target, canvas) {
                if self.rules.stops_at_fault || fault == slice::STOPPED {
                    return Err((fault, slice.offset));
                }
                first.get_or_insert((fault, slice.offset));
            }
        }
        if !canvas.is_whole() {
            first.get_or_insert((Fault::IncompletePicture, self.offset));
        }
        first.map_or(Ok(()), Err)
    }

    fn decode_slice<S: Sample>(
        &self,
        slice: &CodedSlice,
        component: usize,
        target: &Picture<S>,
        canvas: &mut Canvas<S>,
    ) -> Result<()> {
        let header = &slice.header;
        let set = &*header.set;
        let is_adaptive = header.is_adaptive();
        let is_own = |listed: &Listed<Arc<FrameBuffer>>| {
            listed.picture.number == self.buffer.number && (listed.field.is_none() || listed.field == self.field)
        };
        if slice.lists.iter().flatten().flatten().any(is_own) {
            // it would wait for itself
            return Err(NO_REFERENCE);
        }
        let references =
            ReferenceTables::new(header, self.orders, &slice.lists, component, is_adaptive).ok_or(NO_REFERENCE)?;
        let context = SliceContext {
            header,
            set,
            shape: target.shape,
            references,
            groups: groups_of_macroblocks(header),
            largest: (1 << target.shape.bit_depth) - 1,
            follows_old_encoder: self.rules.follows_old_encoder,
            follows_x264: self.rules.follows_x264,
            has_samples: !self.rules.has_no_samples,
            hides_inter_counts: slice.partitions.is_some() && set.constrained_intra,
            shade: slice.shade,
        };
        let number = canvas.add_slice(SliceFilter {
            filter: if self.rules.leaves_out_filter {
                Filter::NONE
            } else {
                header.filter
            },
            is_switching: header.kind.is_switching(),
        });
        let end = payload_bits(&slice.payload).unwrap_or(0);
        let place = (slice.position, end);
        if let Some(partitions) = &slice.partitions {
            if set.uses_cabac {
                return Err(Fault::Unsupported("data partitioning with arithmetic coding"));
            }
            let coefficients = [&partitions.intra, &partitions.inter]
                .map(|partition| partition.as_ref().map(|found| (&*found.payload, found.position)));
            let entropy = PartitionedCavlc::new(&slice.payload, place, coefficients);
            let result = self.run(&context, canvas, target, entropy, number);
            if context.hides_inter_counts && result.is_err_and(|fault| ![slice::STOPPED, MISSING].contains(&fault)) {
                // the first edition of the standard let hidden counts be zero, and some streams still do
                return Err(Fault::Unsupported("intra macroblocks in partitions of their own"));
            }
            result
        } else if set.uses_cabac {
            let entropy = Cabac::new(
                &slice.payload,
                place,
                header.cabac_table,
                header.quantiser,
                has_flags_of_large(set),
            )?;
            self.run(&context, canvas, target, entropy, number)
        } else {
            let entropy = Cavlc::new(&slice.payload, place);
            self.run(&context, canvas, target, entropy, number)
        }
    }

    fn run<S: Sample, E: Entropy>(
        &self,
        context: &SliceContext<'_, S>,
        canvas: &mut Canvas<S>,
        target: &Picture<S>,
        entropy: E,
        number: u32,
    ) -> Result<()> {
        let mut decoder = SliceDecoder::new(context, canvas, target, entropy, number);
        let result = decoder.run();
        if decoder.presence != Presence::Here {
            self.buffer.mark_damaged();
        }
        if decoder.presence == Presence::Lost || decoder.presence == Presence::Unknown && self.rules.needs_references {
            return result.and(Err(NO_REFERENCE));
        }
        result
    }

    /// Shows the picture before in the place of macroblocks that were not decoded.
    fn replace_missing<S: Sample>(&self, component: usize, canvas: &mut Canvas<S>) {
        let shape = canvas.shape;
        let layouts = self.substitute.as_ref().and_then(|buffer| S::components(buffer));
        let view = layouts
            .and_then(|layouts| layouts.get(component))
            .map(|layout| View::new(layout, self.field))
            .filter(|view| view.shape_matches(&shape));
        let number = canvas.add_slice(SliceFilter {
            filter: Filter::NONE,
            is_switching: false,
        });
        let plain = S::new(unknown_sample(self.rules.unknown, shape.bit_depth));
        for index in 0..shape.bands() {
            if canvas.done[index] == shape.width * shape.band_height {
                continue;
            }
            let mut band = canvas.take_band(index);
            for at in 0..shape.width * shape.band_height {
                let macroblock = index * shape.band_height * shape.width + at;
                // the second macroblock of a pair that broke off is there already in part
                if canvas.is_decoded(macroblock) {
                    continue;
                }
                let (x, y) = (macroblock % shape.width, macroblock / shape.width);
                let planes = if canvas.has_samples { shape.planes() } else { 0 };
                for plane in 0..planes {
                    let (width, height) = shape.block(plane);
                    let stride = shape.stride(plane);
                    let first = y * height;
                    let start = shape.plane_start(plane) + first % shape.band_rows(plane) * stride + x * width;
                    let samples = &mut band.samples[start..];
                    match &view {
                        Some(view) => view.each_row(plane, first as i32, height, |row, from| {
                            samples[row * stride..][..width].copy_from_slice(&from[x * width..][..width]);
                        }),
                        None => samples
                            .chunks_mut(stride)
                            .take(height)
                            .for_each(|samples| samples[..width].fill(plain)),
                    }
                }
                band.motion[at] = Motion::INTRA;
                canvas.infos[macroblock] = Info {
                    slice: number,
                    kind: Kind::IntraWhole,
                    ..Info::ABSENT
                };
            }
            canvas.done[index] = shape.width * shape.band_height;
            canvas.bands[index] = Some(band);
        }
    }
}

/// Reads a slice alone. Returns where it can be cut off, by the number of the macroblock that follows, and whether it is free of
/// faults.
pub(crate) fn trace(
    header: &SliceHeader,
    payload: &[u8],
    position: usize,
    rules: Rules,
) -> (Vec<(u32, Option<Cut>)>, bool) {
    let sequence = header.sequence();
    let orders = Orders::default();
    // the numbers only have to differ
    let source = Arc::new(FrameBuffer::new(1, sequence, false));
    source.fill(None);
    let lists = header.references.map(|count| {
        let listed = Listed::substitute(Arc::clone(&source), header.field, orders);
        vec![Some(listed); count as usize]
    });
    let picture = CodedPicture {
        buffer: Arc::new(FrameBuffer::new(2, sequence, header.field.is_some())),
        field: header.field,
        orders,
        slices: vec![CodedSlice {
            header: header.clone(),
            payload: payload.to_vec(),
            position,
            partitions: None,
            offset: 0,
            lists,
            unit: Vec::new(),
            shade: None,
        }],
        substitute: None,
        rules: Rules {
            needs_references: false,
            stops_at_fault: true,
            has_no_samples: true,
            ..rules
        },
        offset: 0,
    };
    match &picture.buffer.samples {
        Samples::Narrow(components) => picture.cuts(components),
        Samples::Wide(components) => picture.cuts(components),
    }
}

impl CodedPicture {
    fn cuts<S: Sample>(&self, components: &[Layout<S>]) -> (Vec<(u32, Option<Cut>)>, bool) {
        let mut canvas = Canvas::new();
        canvas.cuts = Some(Vec::new());
        let result = self.decode_components(components, &mut canvas);
        let is_whole = matches!(result, Ok(()) | Err((Fault::IncompletePicture, _)));
        (canvas.cuts.unwrap_or_default(), is_whole)
    }
}

/// Clause 8.2.2.8.
fn groups_of_macroblocks(header: &SliceHeader) -> Option<Vec<u8>> {
    let groups = header.set.groups.as_ref()?;
    let sequence = header.sequence();
    let units = groups.map(header.group_cycle);
    if sequence.frames_only || header.field.is_some() || sequence.adaptive_fields {
        return Some(units);
    }
    // a unit is a macroblock and the one below it
    let rows = units.chunks_exact(sequence.width as usize);
    Some(rows.flat_map(|row| [row, row].concat()).collect())
}
