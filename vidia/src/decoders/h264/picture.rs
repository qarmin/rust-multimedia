//! Decoded pictures, which other threads read row by row while they are still being decoded.

use std::{
    ops::{Add, Neg, Sub},
    sync::{
        Arc, Mutex, OnceLock, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use crate::decoders::{
    common::{
        Shade,
        media::{Chroma, LostBlocks},
        unknown_sample,
    },
    h264::{decoding::Canvas, parameters::sequence::Sequence, slice_header::Parity},
};

/// Luma samples along the side of a macroblock.
pub(crate) const SIDE: usize = 16;

/// A sample of 8 bits, or one of up to 14.
pub(crate) trait Sample: Copy + Default + Send + Sync + PartialEq + 'static {
    /// Holds what the transforms compute with.
    type Coefficient: Coefficient;

    fn get(self) -> i32;
    /// For values in range.
    fn new(value: i32) -> Self;
    fn components(buffer: &FrameBuffer) -> Option<&[Layout<Self>]>;

    /// The samples when they have 8 bits, for kernels that are made for those.
    fn bytes(_samples: &[Self]) -> Option<&[u8]> {
        None
    }

    fn bytes_mut(_samples: &mut [Self]) -> Option<&mut [u8]> {
        None
    }
}

pub(crate) trait Coefficient:
    Copy + Default + Send + Sync + Ord + Add<Output = Self> + Sub<Output = Self> + Neg<Output = Self> + 'static
{
    /// Keeps the lowest bits; more are only used by damaged streams.
    fn new(value: i32) -> Self;
    fn get(self) -> i32;
    fn plus(self, other: Self) -> Self;
    fn minus(self, other: Self) -> Self;
    fn shifted<const BITS: u32>(self) -> Self;
    fn times(self, factor: Self) -> Self;
}

macro_rules! coefficient {
    ($type:ty) => {
        impl Coefficient for $type {
            #[inline(always)]
            fn new(value: i32) -> Self {
                value as Self
            }

            #[inline(always)]
            fn get(self) -> i32 {
                self as i32
            }

            #[inline(always)]
            fn plus(self, other: Self) -> Self {
                self.wrapping_add(other)
            }

            #[inline(always)]
            fn minus(self, other: Self) -> Self {
                self.wrapping_sub(other)
            }

            #[inline(always)]
            fn shifted<const BITS: u32>(self) -> Self {
                self >> BITS
            }

            #[inline(always)]
            fn times(self, factor: Self) -> Self {
                self.wrapping_mul(factor)
            }
        }
    };
}

coefficient!(i16);
coefficient!(i32);

impl Sample for u8 {
    type Coefficient = i16;

    #[inline(always)]
    fn get(self) -> i32 {
        self.into()
    }

    #[inline(always)]
    fn new(value: i32) -> Self {
        value as Self
    }

    fn components(buffer: &FrameBuffer) -> Option<&[Layout<Self>]> {
        match &buffer.samples {
            Samples::Narrow(components) => Some(components),
            Samples::Wide(_) => None,
        }
    }

    #[inline(always)]
    fn bytes(samples: &[Self]) -> Option<&[u8]> {
        Some(samples)
    }

    #[inline(always)]
    fn bytes_mut(samples: &mut [Self]) -> Option<&mut [u8]> {
        Some(samples)
    }
}

impl Sample for u16 {
    type Coefficient = i32;

    #[inline(always)]
    fn get(self) -> i32 {
        self.into()
    }

    #[inline(always)]
    fn new(value: i32) -> Self {
        value as Self
    }

    fn components(buffer: &FrameBuffer) -> Option<&[Layout<Self>]> {
        match &buffer.samples {
            Samples::Narrow(_) => None,
            Samples::Wide(components) => Some(components),
        }
    }
}

/// Quarter samples to the right and down.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[repr(align(4))]
pub(crate) struct Vector {
    pub(crate) x: i16,
    pub(crate) y: i16,
}

impl Vector {
    pub(crate) const fn new(x: i16, y: i16) -> Self {
        Self { x, y }
    }

    /// Both parts in one number.
    #[inline(always)]
    pub(crate) const fn bits(self) -> u32 {
        (self.x as u16 as u32) << 16 | self.y as u16 as u32
    }
}

/// Tells reference pictures apart, also between slices whose lists differ: twice the bit for the parity of a field and
/// the number of the frame.
pub(crate) type Key = u32;

pub(crate) const NO_PICTURE: Key = 0;
const FIELD_BITS: u32 = 2;

pub(crate) const fn key(frame: u32, field: Option<Parity>) -> Key {
    let field = match field {
        None => 0,
        Some(Parity::Top) => 1,
        Some(Parity::Bottom) => 2,
    };
    frame << FIELD_BITS | field
}

pub(crate) const fn frame_of(key: Key) -> u32 {
    key >> FIELD_BITS
}

pub(crate) const fn field_of(key: Key) -> Option<Parity> {
    match key & ((1 << FIELD_BITS) - 1) {
        1 => Some(Parity::Top),
        2 => Some(Parity::Bottom),
        _ => None,
    }
}

/// Index of a reference where a list is not used.
pub(crate) const UNUSED: i8 = -1;

/// How a macroblock was predicted, by list. Blocks of 4x4 and 8x8 samples count row by row.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Motion {
    pub(crate) vectors: [[Vector; 16]; 2],
    pub(crate) pictures: [[Key; 4]; 2],
    pub(crate) indices: [[i8; 4]; 2],
    /// Of a field macroblock in a frame.
    pub(crate) is_field: bool,
    /// The whole macroblock moves together.
    pub(crate) is_whole: bool,
}

impl Motion {
    /// Whether all of it is predicted from the same pictures.
    #[inline(always)]
    pub(crate) fn has_one_reference(&self) -> bool {
        self.indices.iter().all(|indices| {
            u32::from_ne_bytes(indices.map(i8::cast_unsigned)) == u32::from(indices[0].cast_unsigned()) * 0x0101_0101
        })
    }

    /// Whether any part was predicted.
    pub(crate) fn is_used(&self) -> bool {
        self.indices != [[UNUSED; 4]; 2]
    }

    pub(crate) const INTRA: Self = Self {
        vectors: [[Vector::new(0, 0); 16]; 2],
        pictures: [[NO_PICTURE; 4]; 2],
        indices: [[UNUSED; 4]; 2],
        is_field: false,
        is_whole: true,
    };
}

/// Sizes of the planes of a picture that is coded as one: a frame, a field or one plane of either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shape {
    /// In macroblocks.
    pub(crate) width: usize,
    pub(crate) height: usize,
    pub(crate) chroma: Chroma,
    pub(crate) bit_depth: u32,
    /// Rows of macroblocks that are stored together: two when macroblocks come in pairs.
    pub(crate) band_height: usize,
}

impl Shape {
    pub(crate) const fn planes(&self) -> usize {
        if matches!(self.chroma, Chroma::Monochrome) {
            1
        } else {
            3
        }
    }

    /// Size of a macroblock in a plane.
    #[inline(always)]
    pub(crate) const fn block(&self, plane: usize) -> (usize, usize) {
        if plane == 0 {
            return (SIDE, SIDE);
        }
        match self.chroma {
            Chroma::Yuv420 => (SIDE / 2, SIDE / 2),
            Chroma::Yuv422 => (SIDE / 2, SIDE),
            _ => (SIDE, SIDE),
        }
    }

    /// Samples in a row of a plane.
    #[inline(always)]
    pub(crate) const fn stride(&self, plane: usize) -> usize {
        self.width * self.block(plane).0
    }

    /// Rows of a plane in a band.
    #[inline(always)]
    pub(crate) const fn band_rows(&self, plane: usize) -> usize {
        self.band_height * self.block(plane).1
    }

    /// Where a plane begins in the samples of a band.
    #[inline(always)]
    pub(crate) const fn plane_start(&self, plane: usize) -> usize {
        match plane {
            0 => 0,
            1 => self.stride(0) * self.band_rows(0),
            _ => self.stride(0) * self.band_rows(0) + (plane - 1) * self.stride(1) * self.band_rows(1),
        }
    }

    pub(crate) const fn bands(&self) -> usize {
        self.height.div_ceil(self.band_height)
    }

    pub(crate) const fn rows(&self, plane: usize) -> usize {
        self.height * self.block(plane).1
    }

    pub(crate) const fn macroblocks(&self) -> usize {
        self.width * self.height
    }
}

/// One row of macroblocks, or one of pairs of them.
pub(crate) struct Band<S> {
    /// Plane by plane.
    pub(crate) samples: Box<[S]>,
    pub(crate) motion: Box<[Motion]>,
}

impl<S: Sample> Band<S> {
    /// Without reference pictures nobody asks for motion.
    pub(crate) fn new(shape: &Shape, has_samples: bool, motion: &[Motion]) -> Self {
        let count = if has_samples {
            shape.plane_start(shape.planes())
        } else {
            0
        };
        Self {
            samples: vec![S::default(); count].into(),
            motion: motion.into(),
        }
    }

    /// Stands in the place of a band that is somewhere else.
    pub(crate) fn empty() -> Self {
        Self {
            samples: Box::default(),
            motion: Box::default(),
        }
    }

    pub(crate) fn plain(shape: &Shape, shade: Option<Shade>) -> Self {
        let mut band = Self::new(shape, true, &vec![Motion::INTRA; shape.width * shape.band_height]);
        band.samples.fill(S::new(unknown_sample(shade, shape.bit_depth)));
        band
    }
}

/// A coded picture, or one that is absent.
pub(crate) struct Picture<S> {
    pub(crate) shape: Shape,
    bands: Box<[OnceLock<Arc<Band<S>>>]>,
}

impl<S: Sample> Picture<S> {
    fn new(shape: Shape) -> Self {
        Self {
            shape,
            bands: (0..shape.bands()).map(|_| OnceLock::new()).collect(),
        }
    }

    /// Waits until the row is decoded.
    #[inline]
    pub(crate) fn band(&self, index: usize) -> &Band<S> {
        let band = &self.bands[index];
        band.get().unwrap_or_else(|| band.wait())
    }

    pub(crate) fn publish(&self, index: usize, band: Band<S>) {
        // a band that is there already was filled because of damage
        let _ = self.bands[index].set(Arc::new(band));
    }

    /// Fills what nobody decodes any more, so that nobody waits for it. All of that is the same band, as large
    /// pictures would take long to fill when somebody wants to stop.
    pub(crate) fn fill(&self, shade: Option<Shade>) {
        let plain = OnceLock::new();
        for band in &self.bands {
            band.get_or_init(|| Arc::clone(plain.get_or_init(|| Arc::new(Band::plain(&self.shape, shade)))));
        }
    }

    /// The rows of a plane from `first` on, as many at once as lie together.
    pub(crate) fn plane_rows(&self, plane: usize, first: usize, count: usize) -> impl Iterator<Item = &[S]> {
        let (rows, stride) = (self.shape.band_rows(plane), self.shape.stride(plane));
        let start = self.shape.plane_start(plane);
        let end = first + count;
        (first / rows..end.div_ceil(rows)).map(move |index| {
            let rows_of_band = first.max(index * rows)..end.min((index + 1) * rows);
            let place = |row: usize| start + (row - index * rows) * stride;
            &self.band(index).samples[place(rows_of_band.start)..place(rows_of_band.end)]
        })
    }

    /// A row of samples of the whole picture.
    pub(crate) fn row(&self, plane: usize, y: usize) -> &[S] {
        let rows = self.shape.band_rows(plane);
        let stride = self.shape.stride(plane);
        let start = self.shape.plane_start(plane) + y % rows * stride;
        &self.band(y / rows).samples[start..start + stride]
    }
}

/// How the samples of a frame, or of one plane of it, were coded.
pub(crate) enum Layout<S> {
    Frame(Picture<S>),
    Fields([Picture<S>; 2]),
}

pub(crate) enum Samples {
    Narrow(Vec<Layout<u8>>),
    Wide(Vec<Layout<u16>>),
}

/// What a frame is decoded into. References and the output share it.
pub(crate) struct FrameBuffer {
    /// Never zero.
    pub(crate) number: u32,
    pub(crate) sequence: Arc<Sequence>,
    pub(crate) samples: Samples,
    is_damaged: AtomicBool,
    lost: Mutex<Option<LostBlocks>>,
    /// Nobody needs its samples, so that it has none.
    is_left_out: AtomicBool,
    /// Pictures of this frame that are being decoded.
    unfinished: AtomicUsize,
}

impl FrameBuffer {
    /// `is_split` tells that the fields are coded one after the other.
    pub(crate) fn new(number: u32, sequence: &Arc<Sequence>, is_split: bool) -> Self {
        let fields = if is_split { 2 } else { 1 };
        let shape = Shape {
            width: sequence.width as usize,
            height: sequence.height as usize / fields,
            chroma: sequence.format.coded_chroma(),
            bit_depth: sequence.format.bit_depth,
            band_height: if sequence.adaptive_fields && !is_split { 2 } else { 1 },
        };
        let components = if sequence.format.separate_planes { 3 } else { 1 };
        Self {
            number,
            sequence: Arc::clone(sequence),
            samples: if sequence.has_wide_samples() {
                Samples::Wide(layouts(shape, components, is_split))
            } else {
                Samples::Narrow(layouts(shape, components, is_split))
            },
            is_damaged: AtomicBool::new(false),
            lost: Mutex::new(None),
            is_left_out: AtomicBool::new(false),
            unfinished: AtomicUsize::new(0),
        }
    }

    pub(crate) fn mark_damaged(&self) {
        self.is_damaged.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_damaged(&self) -> bool {
        self.is_damaged.load(Ordering::Relaxed)
    }

    /// Remembers what a canvas lacks when nothing more is decoded into it.
    pub(crate) fn lose<S: Sample>(&self, canvas: &Canvas<S>, field: Option<Parity>) {
        let Some((first, count)) = canvas.missing() else { return };
        // a row of a field lies in two rows of the frame
        let first = match field {
            Some(_) => first + first / canvas.width() * canvas.width(),
            None => first,
        };
        let mut lost = self.lost.lock().unwrap_or_else(PoisonError::into_inner);
        let before = lost.unwrap_or(LostBlocks {
            side: SIDE as u32,
            first: u32::MAX,
            count: 0,
            total: self.sequence.width * self.sequence.height,
        });
        *lost = Some(LostBlocks {
            first: before.first.min(first as u32),
            // each of three planes may lack the same macroblocks
            count: (before.count + count as u32).min(before.total),
            ..before
        });
    }

    pub(crate) fn lost_blocks(&self) -> Option<LostBlocks> {
        *self.lost.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(crate) fn leave_out(&self) {
        self.is_left_out.store(true, Ordering::Relaxed);
    }

    pub(crate) fn is_left_out(&self) -> bool {
        self.is_left_out.load(Ordering::Relaxed)
    }

    pub(crate) fn begin_picture(&self) {
        self.unfinished.fetch_add(1, Ordering::Relaxed);
    }

    pub(crate) fn end_picture(&self) {
        // whoever sees that nothing is left also sees whether something was damaged
        self.unfinished.fetch_sub(1, Ordering::Release);
    }

    pub(crate) fn is_finished(&self) -> bool {
        self.unfinished.load(Ordering::Acquire) == 0
    }

    /// Fills everything that is not decoded, with grey if nothing else is asked for.
    pub(crate) fn fill(&self, shade: Option<Shade>) {
        fn fill_all<S: Sample>(components: &[Layout<S>], shade: Option<Shade>) {
            for layout in components {
                match layout {
                    Layout::Frame(picture) => picture.fill(shade),
                    Layout::Fields(fields) => fields.iter().for_each(|picture| picture.fill(shade)),
                }
            }
        }
        match &self.samples {
            Samples::Narrow(components) => fill_all(components, shade),
            Samples::Wide(components) => fill_all(components, shade),
        }
    }
}

fn layouts<S: Sample>(shape: Shape, components: usize, is_split: bool) -> Vec<Layout<S>> {
    (0..components)
        .map(|_| {
            if is_split {
                Layout::Fields([Picture::new(shape), Picture::new(shape)])
            } else {
                Layout::Frame(Picture::new(shape))
            }
        })
        .collect()
}
