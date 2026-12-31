//! Goes over the macroblocks of a slice, clause 7.3.4.

use std::mem;

use super::{
    canvas::{Canvas, Differences, Info, Kind},
    deblock,
    inter::Scratch,
    motion::Grid,
    neighbours::{Near, Place},
    references::{Reference, ReferenceTables, WHOLE},
    residual::Coefficients,
};
use crate::decoders::{
    common::{Shade, interrupt},
    h264::{
        entropy::{Entropy, Levels},
        fault::{Fault, Result},
        parameters::picture_set::PictureSet,
        picture::{Band, Picture, Sample, Shape},
        references::lists::Presence,
        scaling::chroma_quantiser,
        slice_header::{SliceHeader, SliceKind},
    },
};

pub(super) const STOPPED: Fault = Fault::Invalid(interrupt::STOPPED);

/// What the macroblocks of a slice have in common.
pub(super) struct SliceContext<'a, S> {
    pub(super) header: &'a SliceHeader,
    pub(super) set: &'a PictureSet,
    pub(super) shape: Shape,
    pub(super) references: ReferenceTables<'a, S>,
    /// The group of every macroblock, or of every pair, when there are several.
    pub(super) groups: Option<Vec<u8>>,
    /// Largest value of a sample.
    pub(super) largest: i32,
    pub(super) follows_old_encoder: bool,
    pub(super) follows_x264: bool,
    /// See [`Rules::has_no_samples`](super::Rules::has_no_samples).
    pub(super) has_samples: bool,
    /// Numbers of coefficients of inter macroblocks do not count for intra macroblocks, which can be read without them.
    pub(super) hides_inter_counts: bool,
    /// See [`CodedSlice::shade`](super::CodedSlice::shade).
    pub(super) shade: Option<Shade>,
}

pub(super) struct SliceDecoder<'a, S: Sample, E> {
    pub(super) slice: &'a SliceContext<'a, S>,
    pub(super) canvas: &'a mut Canvas<S>,
    pub(super) target: &'a Picture<S>,
    pub(super) entropy: E,
    pub(super) band: Band<S>,
    pub(super) band_index: usize,
    /// Number of the slice in the canvas.
    number: u32,
    pub(super) place: Place,
    pub(super) near: Near,
    /// Coefficients are in the order of fields.
    pub(super) is_field: bool,
    pub(super) is_b: bool,
    /// See [`WHOLE`].
    pub(super) view: usize,
    pub(super) levels: Levels,
    pub(super) coefficients: [Coefficients<S::Coefficient>; 3],
    pub(super) bypasses_transform: bool,
    /// The coefficients of the macroblock are stored without scaling and transforms of DC values.
    pub(super) keeps_levels: bool,
    pub(super) has_flags_of_large: bool,
    pub(super) grids: [Grid; 2],
    pub(super) references: [[i8; 4]; 2],
    /// Lengths of the lists as this macroblock sees them.
    pub(super) reference_counts: [u32; 2],
    /// A vector is longer than any.
    pub(super) is_far: bool,
    /// Parts of the macroblock are smaller than 8x8 samples.
    pub(super) is_split_finely: bool,
    /// Of the reference picture that is known least.
    pub(super) presence: Presence,
    pub(super) scratch: Scratch<S>,
    /// `QPY`
    pub(super) quantiser: i32,
    /// `QP'Y`, `QP'Cb` and `QP'Cr`
    pub(super) quantisers: [usize; 3],
    pub(super) had_delta: bool,
}

impl<'a, S: Sample, E: Entropy> SliceDecoder<'a, S, E> {
    pub(super) fn new(
        slice: &'a SliceContext<'a, S>,
        canvas: &'a mut Canvas<S>,
        target: &'a Picture<S>,
        entropy: E,
        number: u32,
    ) -> Self {
        let mut decoder = Self {
            slice,
            canvas,
            target,
            entropy,
            band: Band::empty(),
            band_index: usize::MAX,
            number,
            place: Place::default(),
            near: Near::default(),
            is_field: slice.header.field.is_some(),
            is_b: slice.header.kind == SliceKind::B,
            view: WHOLE,
            levels: Levels::new(),
            coefficients: [Coefficients::new(), Coefficients::new(), Coefficients::new()],
            bypasses_transform: false,
            keeps_levels: false,
            has_flags_of_large: super::has_flags_of_large(slice.set),
            grids: [Grid::new(), Grid::new()],
            references: Default::default(),
            reference_counts: slice.header.references,
            is_far: false,
            is_split_finely: false,
            presence: Presence::Here,
            scratch: Scratch::new(),
            quantiser: 0,
            quantisers: [0; 3],
            had_delta: false,
        };
        decoder.set_quantiser(slice.header.quantiser);
        decoder
    }

    /// Decodes until the data ends or something is wrong. Rows that are complete are filtered and handed out.
    pub(super) fn run(&mut self) -> Result<()> {
        let result = if self.slice.shape.band_height == 2 {
            self.run_pairs()
        } else {
            self.run_single()
        };
        self.put_band_back();
        deblock::advance(self.canvas, self.target);
        result
    }

    fn run_single(&mut self) -> Result<()> {
        let width = self.slice.shape.width;
        let count = self.slice.shape.macroblocks();
        let is_intra = self.slice.header.kind.is_intra();
        let mut next = self.slice.header.first_macroblock as usize;
        loop {
            if next >= count {
                return Err(Fault::SliceOutside);
            }
            self.enter_band(next / width)?;
            if self.canvas.is_decoded(next) {
                return Err(Fault::Invalid("H.264 slice: a macroblock comes twice"));
            }
            self.enter(next % width, next / width, false);
            if !is_intra && self.is_skipped()? {
                self.decode_skipped();
            } else {
                self.decode_macroblock()?;
            }
            self.entropy.check()?;
            self.leave(1);
            self.note_cut(next, count);
            if self.entropy.is_last() {
                return self.entropy.finish();
            }
            next = self.behind(next, count);
        }
    }

    /// Macroblocks come in pairs that are coded as frame or as field.
    fn run_pairs(&mut self) -> Result<()> {
        let width = self.slice.shape.width;
        let count = self.slice.shape.macroblocks() / 2;
        let is_intra = self.slice.header.kind.is_intra();
        let mut next = self.slice.header.first_macroblock as usize;
        loop {
            if next >= count {
                return Err(Fault::SliceOutside);
            }
            let (x, y) = (next % width, next / width * 2);
            self.enter_band(next / width)?;
            if self.canvas.is_decoded(y * width + x) {
                return Err(Fault::Invalid("H.264 slice: a macroblock comes twice"));
            }
            let (mut is_field, context) = self.fields_around(x, y);
            let mut skipped = [false; 2];
            if is_intra {
                is_field = self.entropy.is_field(context);
            } else {
                self.enter(x, y, is_field);
                skipped[0] = self.is_skipped()?;
                if skipped[0] {
                    // the lower one sees the upper one as its neighbour
                    self.canvas.infos[self.place.index] = Info {
                        slice: self.number,
                        kind: Kind::Skipped,
                        is_field,
                        ..Info::ABSENT
                    };
                    self.enter(x, y + 1, is_field);
                    skipped[1] = self.is_skipped()?;
                }
                if !skipped[1] {
                    is_field = self.entropy.is_field(context);
                }
            }
            for lower in 0..2 {
                self.enter(x, y + lower, is_field);
                if lower == 1 && !is_intra && !skipped[0] {
                    skipped[1] = self.is_skipped()?;
                }
                if skipped[lower] {
                    self.decode_skipped();
                } else {
                    self.decode_macroblock()?;
                }
                self.entropy.check()?;
            }
            self.leave(2);
            self.note_cut(next, count);
            if self.entropy.is_last() {
                return self.entropy.finish();
            }
            next = self.behind(next, count);
        }
    }

    fn note_cut(&mut self, current: usize, count: usize) {
        if self.canvas.cuts.is_some() {
            let cut = self.entropy.cut();
            let next = self.behind(current, count) as u32;
            self.canvas.cuts.iter_mut().for_each(|cuts| cuts.push((next, cut)));
        }
    }

    /// The field flag that a pair has when it is not coded, and the context for reading it.
    fn fields_around(&self, x: usize, y: usize) -> (bool, usize) {
        let width = self.slice.shape.width;
        let known = |is_inside: bool, index: usize| {
            let info = is_inside.then(|| &self.canvas.infos[index])?;
            (info.slice == self.number).then_some(info.is_field)
        };
        let index = y * width + x;
        let left = known(x > 0, index.wrapping_sub(1));
        let above = known(y > 1, index.wrapping_sub(2 * width));
        let context = usize::from(left == Some(true)) + usize::from(above == Some(true));
        (left.or(above).unwrap_or(false), context)
    }

    fn is_skipped(&mut self) -> Result<bool> {
        let context = if E::IS_ARITHMETIC {
            let counts = |index: usize| {
                let kind = self.canvas.infos[index].kind;
                usize::from(!matches!(kind, Kind::Absent | Kind::Skipped))
            };
            counts(self.near.left[0].macroblock) + counts(self.near.above)
        } else {
            0
        };
        self.entropy.is_skipped(self.is_b, context)
    }

    /// Clause 8.2.2: the next macroblock, or pair, of the same slice group.
    fn behind(&self, current: usize, count: usize) -> usize {
        let Some(groups) = &self.slice.groups else {
            return current + 1;
        };
        let group = groups.get(current);
        (current + 1..count)
            .find(|&next| groups.get(next) == group)
            .unwrap_or(count)
    }

    fn enter_band(&mut self, index: usize) -> Result<()> {
        if index == self.band_index {
            return Ok(());
        }
        if interrupt::requested() {
            return Err(STOPPED);
        }
        self.put_band_back();
        deblock::advance(self.canvas, self.target);
        self.band = self.canvas.take_band(index);
        self.band_index = index;
        Ok(())
    }

    fn put_band_back(&mut self) {
        if self.band_index != usize::MAX {
            let band = mem::replace(&mut self.band, Band::empty());
            self.canvas.bands[self.band_index] = Some(band);
            self.band_index = usize::MAX;
        }
    }

    /// Sets everything that depends on the place of a macroblock.
    fn enter(&mut self, x: usize, y: usize, is_field: bool) {
        let shape = &self.slice.shape;
        self.place = Place {
            x,
            y,
            index: y * shape.width + x,
            slice: self.number,
            is_paired: shape.band_height == 2,
            is_field,
        };
        self.near = Near::find(self.canvas, &self.place);
        if self.place.is_paired {
            self.is_field = is_field;
            let header = self.slice.header;
            self.reference_counts = header.references.map(|count| if is_field { 2 * count } else { count });
            self.view = if is_field {
                WHOLE + 1 + usize::from(self.place.is_lower())
            } else {
                WHOLE
            };
        }
    }

    /// Finishes the last macroblock, or the last two that lie above each other.
    fn leave(&mut self, count: usize) {
        self.canvas.keep_bottom(&self.band, self.band_index, self.place.x);
        self.canvas.done[self.band_index] += count;
    }

    /// Keeps what neighbours need. Samples and motion are in the band already.
    pub(super) fn store(&mut self, info: Info, differences: &Differences) {
        self.canvas.infos[self.place.index] = info;
        if E::IS_ARITHMETIC && !self.slice.header.kind.is_intra() {
            self.canvas.differences[self.place.index] = *differences;
        }
    }

    pub(super) fn new_info(&self, kind: Kind) -> Info {
        Info {
            slice: self.number,
            kind,
            is_field: self.place.is_field,
            ..Info::ABSENT
        }
    }

    pub(super) fn set_quantiser(&mut self, quantiser: i32) {
        self.quantiser = quantiser;
        let format = self.slice.set.sequence.format;
        let more = 6 * (format.bit_depth as i32 - 8);
        let offsets = self.slice.set.chroma_offsets;
        let of_chroma = |offset: i32| chroma_quantiser((quantiser + offset).clamp(-more, 51)) + more;
        self.quantisers =
            [quantiser + more, of_chroma(offsets[0]), of_chroma(offsets[1])].map(|value| value.max(0) as usize);
        self.bypasses_transform = self.slice.set.sequence.bypasses_transform && self.quantisers[0] == 0;
    }

    /// Quantisers for the deblocking filter, which knows nothing of the bit depth.
    pub(super) fn filter_quantisers(&self, quantiser: i32) -> [i8; 3] {
        let lowest = -6 * (self.slice.shape.bit_depth as i32 - 8);
        let of_chroma = |offset: i32| chroma_quantiser((quantiser + offset).clamp(lowest, 51)) as i8;
        let [first, second] = self.slice.set.chroma_offsets;
        [quantiser as i8, of_chroma(first), of_chroma(second)]
    }

    pub(super) const fn quantiser_of(&self, plane: usize) -> usize {
        self.quantisers[plane]
    }

    #[inline(always)]
    pub(super) fn reference(&self, list: usize, index: i8) -> &Reference<'a, S> {
        self.slice.references.get(self.view, list, index)
    }

    /// Lists that the slice uses.
    pub(super) const fn lists(&self) -> usize {
        if self.is_b { 2 } else { 1 }
    }

    pub(super) const fn motion_index(&self) -> usize {
        self.place.y % self.slice.shape.band_height * self.slice.shape.width + self.place.x
    }

    /// Where the macroblock begins in the samples of the band, and the distance of its rows.
    #[inline(always)]
    pub(super) const fn origin(&self, plane: usize) -> (usize, usize) {
        let shape = &self.slice.shape;
        let stride = shape.stride(plane);
        let (width, height) = shape.block(plane);
        let lower = self.place.y % shape.band_height;
        let first_row = if self.place.is_field { lower } else { lower * height };
        let start = shape.plane_start(plane) + first_row * stride + self.place.x * width;
        (start, if self.place.is_field { 2 * stride } else { stride })
    }
}
