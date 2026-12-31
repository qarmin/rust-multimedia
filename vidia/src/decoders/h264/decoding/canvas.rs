//! A picture while it is decoded: its rows before and after the deblocking filter and what is known of its macroblocks.

use crate::decoders::{
    common::arithmetic_writer::Cut,
    h264::{
        picture::{Band, Motion, Picture, SIDE, Sample, Shape},
        slice_header::Filter,
    },
};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Kind {
    /// Not decoded, also what stands for neighbours that do not count.
    #[default]
    Absent,
    /// In blocks of 4x4 samples.
    IntraSmall,
    /// In blocks of 8x8 samples.
    IntraLarge,
    IntraWhole,
    /// In blocks of 4x4 samples whose prediction is transformed, of slices that switch between streams.
    IntraSwitching,
    /// The samples themselves.
    Raw,
    Inter,
    /// All of it follows from neighbours, but it has coefficients.
    Direct,
    Skipped,
}

impl Kind {
    pub(super) const fn is_intra(self) -> bool {
        matches!(
            self,
            Self::IntraSmall | Self::IntraLarge | Self::IntraWhole | Self::IntraSwitching | Self::Raw
        )
    }
}

/// Prediction of a block that is not coded with one of the nine directions, clause 8.3.1.1.
pub(super) const INTRA_DC: u8 = 2;
/// Coefficients of each block of a macroblock whose samples are coded as they are.
pub(super) const RAW_COUNT: u8 = 16;

/// What a macroblock leaves for its neighbours and for the deblocking filter. Blocks of 4x4 samples count row by row.
#[derive(Debug, Clone, Copy)]
pub(super) struct Info {
    /// Grows with every slice of the stream, zero for none.
    pub(super) slice: u32,
    pub(super) kind: Kind,
    /// Of a field macroblock in a frame.
    pub(super) is_field: bool,
    pub(super) has_large_transform: bool,
    pub(super) chroma_mode: u8,
    /// `CodedBlockPatternLuma` and `CodedBlockPatternChroma`
    pub(super) luma_pattern: u8,
    pub(super) chroma_pattern: u8,
    /// A bit for every plane whose DC coefficients are coded on their own and not all zero.
    pub(super) dc: u8,
    /// A bit for every 8x8 block whose motion follows from neighbours.
    pub(super) direct: u8,
    /// `QPY` and what the filter uses for the other planes.
    pub(super) quantisers: [i8; 3],
    /// A bit for every block of luma in a transform block that is not empty.
    pub(super) coded: u16,
    pub(super) modes: [u8; 16],
    pub(super) counts: [[u8; 16]; 3],
}

impl Info {
    pub(super) const ABSENT: Self = Self {
        slice: 0,
        kind: Kind::Absent,
        is_field: false,
        has_large_transform: false,
        chroma_mode: 0,
        luma_pattern: 0,
        chroma_pattern: 0,
        dc: 0,
        direct: 0,
        quantisers: [0; 3],
        coded: 0,
        modes: [INTRA_DC; 16],
        counts: [[0; 16]; 3],
    };
}

/// Lengths of the differences of motion vectors along the lower and the right edge of a macroblock, by list, each up to
/// [`LARGEST_DIFFERENCE`]. Contexts of CABAC follow from them.
pub(super) type Differences = [[[u8; 2]; 8]; 2];

/// More makes no difference, also when a field macroblock halves it.
pub(super) const LARGEST_DIFFERENCE: u32 = 127;

/// What the deblocking filter has to know of a slice.
#[derive(Debug, Clone, Copy)]
pub(super) struct SliceFilter {
    pub(super) filter: Filter,
    /// Counts as intra for the filter.
    pub(super) is_switching: bool,
}

/// Kept between pictures, so that nothing is allocated for most of them.
pub(crate) struct Canvas<S> {
    pub(super) shape: Shape,
    /// The picture is a field.
    pub(super) is_field: bool,
    /// The bands have motion, but only have samples when this is set.
    pub(super) has_samples: bool,
    /// Every macroblock of a slice by the number of the one that follows, when somebody asks for it.
    pub(super) cuts: Option<Vec<(u32, Option<Cut>)>>,
    /// Rows that are not published yet.
    pub(super) bands: Vec<Option<Band<S>>>,
    /// Macroblocks of every row that are decoded.
    pub(super) done: Vec<usize>,
    /// Of a row where nothing is predicted; a copy of all of it is faster than of one macroblock after the other.
    blank: Vec<Motion>,
    /// One more than there are macroblocks: the last one stands for neighbours that are not available.
    pub(super) infos: Vec<Info>,
    pub(super) differences: Vec<Differences>,
    /// The last rows of samples of every band by plane, as they were before the filter.
    pub(super) bottoms: [Vec<S>; 3],
    /// Of the slices of the picture, whose numbers follow `first_slice`.
    pub(super) filters: Vec<SliceFilter>,
    pub(super) first_slice: u32,
    /// Rows that the filter has passed.
    pub(super) filtered: usize,
    /// A macroblock of the picture was only possible by [`Constraint::LikeX264`](super::neighbours::Constraint::LikeX264).
    pub(super) deviates_like_x264: bool,
}

impl<S: Sample> Canvas<S> {
    pub(crate) const fn new() -> Self {
        Self {
            shape: Shape {
                width: 0,
                height: 0,
                chroma: crate::decoders::common::media::Chroma::Monochrome,
                bit_depth: 8,
                band_height: 1,
            },
            is_field: false,
            has_samples: true,
            cuts: None,
            bands: Vec::new(),
            done: Vec::new(),
            blank: Vec::new(),
            infos: Vec::new(),
            differences: Vec::new(),
            bottoms: [Vec::new(), Vec::new(), Vec::new()],
            filters: Vec::new(),
            first_slice: 1,
            filtered: 0,
            deviates_like_x264: false,
        }
    }

    pub(super) fn begin(&mut self, shape: Shape, is_field: bool, has_samples: bool) {
        self.has_samples = has_samples;
        self.is_field = is_field;
        if self.shape != shape {
            self.shape = shape;
            self.infos = vec![Info::ABSENT; shape.macroblocks() + 1];
            self.blank = vec![Motion::INTRA; shape.width * shape.band_height];
            self.differences = vec![Differences::default(); shape.macroblocks() + 1];
            for plane in 0..shape.planes() {
                self.bottoms[plane] = vec![S::default(); shape.bands() * shape.band_height * shape.stride(plane)];
            }
        }
        self.bands.clear();
        self.bands.resize_with(shape.bands(), || None);
        self.done.clear();
        self.done.resize(shape.bands(), 0);
        self.first_slice = self.first_slice.wrapping_add(self.filters.len() as u32);
        self.filters.clear();
        self.filtered = 0;
        self.deviates_like_x264 = false;
        const LAST_SLICE: u32 = u32::MAX / 2;
        if self.first_slice > LAST_SLICE {
            self.first_slice = 1;
            self.infos.fill(Info::ABSENT);
        }
    }

    /// Returns the number that its macroblocks carry.
    pub(super) fn add_slice(&mut self, filter: SliceFilter) -> u32 {
        self.filters.push(filter);
        self.first_slice + self.filters.len() as u32 - 1
    }

    pub(super) fn filter_of(&self, slice: u32) -> &SliceFilter {
        &self.filters[(slice - self.first_slice) as usize]
    }

    pub(super) fn is_decoded(&self, macroblock: usize) -> bool {
        self.infos[macroblock].slice >= self.first_slice
    }

    /// Takes a row out to decode into it.
    pub(super) fn take_band(&mut self, index: usize) -> Band<S> {
        self.bands[index]
            .take()
            .unwrap_or_else(|| Band::new(&self.shape, self.has_samples, &self.blank))
    }

    /// Keeps the last rows of samples of a macroblock or of a pair, which prediction inside of pictures needs without the
    /// filter.
    pub(super) fn keep_bottom(&mut self, band: &Band<S>, index: usize, x: usize) {
        if !self.has_samples {
            return;
        }
        for plane in 0..self.shape.planes() {
            let stride = self.shape.stride(plane);
            let width = self.shape.block(plane).0;
            let rows = self.shape.band_height;
            let first = self.shape.plane_start(plane) + (self.shape.band_rows(plane) - rows) * stride;
            for row in 0..rows {
                let from = first + row * stride + x * width;
                let to = (index * rows + row) * stride + x * width;
                self.bottoms[plane][to..to + width].copy_from_slice(&band.samples[from..from + width]);
            }
        }
    }

    pub(super) fn is_whole(&self) -> bool {
        self.done
            .iter()
            .all(|&done| done == self.shape.width * self.shape.band_height)
    }

    /// In macroblocks.
    pub(crate) const fn width(&self) -> usize {
        self.shape.width
    }

    /// The first macroblock that is not decoded, and how many there are.
    pub(crate) fn missing(&self) -> Option<(usize, usize)> {
        let mut missing = (0..self.shape.macroblocks()).filter(|&macroblock| !self.is_decoded(macroblock));
        let first = missing.next()?;
        Some((first, 1 + missing.count()))
    }

    /// Hands rows out that nothing changes any more.
    pub(super) fn publish(&mut self, target: &Picture<S>, index: usize) {
        if let Some(band) = self.bands[index].take() {
            target.publish(index, band);
        }
    }
}

/// Rows of 4x4 blocks and blocks in such a row.
pub(super) const BLOCKS: usize = SIDE / 4;
