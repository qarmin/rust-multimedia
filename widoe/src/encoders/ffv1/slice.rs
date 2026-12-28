//! Slices: where they are, RFC 9043, sections 4.5 to 4.9, and the samples in them, section 3.

use crate::encoders::{
    common::{Frame, Sampling},
    ffv1::{
        checksum,
        model::Model,
        range::{CONTEXT_SIZE, INITIAL_STATE, RangeEncoder, Transitions},
    },
};

/// Pictures up to this size may be one slice, RFC 9043, section 5.
const MAX_WHOLE: u32 = 101_376;
/// No slice of a larger picture may be more than a quarter of it.
const MIN_SLICES: u32 = 4;
const SLICE_SAMPLES: u32 = 1 << 18;
/// Slices next to each other learn what their part of the picture is like: 2 percent smaller than four rows at 1280x720.
const COLUMNS: u32 = 4;
const MIN_DIVIDED_WIDTH: u32 = 128;
/// Luma, chroma and transparency learn separately.
const CHROMA: usize = 1;
const ALPHA: usize = 2;
const KIND_OF_PLANE: [usize; 4] = [0, CHROMA, CHROMA, ALPHA];
/// Samples to the left of a row that the prediction looks at; one more is needed to the right.
const BORDER: usize = 2;
const PROGRESSIVE: i32 = 3;
const SIGN_16: i32 = 1 << 15;
const NO_ERROR: u8 = 0;

/// How a side of the picture is divided. Chroma mostly has a sample for every two of luma, so that parts should begin at even ones: chroma that two
/// parts share is coded twice, and the last sample of an odd side is lost when the last part begins at an odd one.
fn parts(side: u32, wanted: u32) -> u32 {
    let is_even = |index: u32, count: u32| start(index, side, count).is_multiple_of(2);
    let wanted = wanted.min(side);
    (wanted..=(2 * wanted).min(side))
        .find(|&count| (0..count).all(|index| is_even(index, count)))
        .or_else(|| (wanted..=side).find(|&count| side.is_multiple_of(2) || is_even(count - 1, count)))
        .unwrap_or(wanted)
}

/// Slices next to each other and below each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Raster {
    pub columns: u32,
    pub rows: u32,
}

impl Raster {
    pub fn new(width: u32, height: u32) -> Self {
        let (columns, rows) = if width * height <= MAX_WHOLE {
            (1, 1)
        } else {
            let slices = (width * height).div_ceil(SLICE_SAMPLES).max(MIN_SLICES);
            let columns = if width < MIN_DIVIDED_WIDTH { 1 } else { COLUMNS };
            (columns, slices.div_ceil(columns))
        };
        Self {
            columns: parts(width, columns),
            rows: parts(height, rows),
        }
    }

    pub const fn slices(self) -> u32 {
        self.columns * self.rows
    }
}

const fn start(index: u32, side: u32, count: u32) -> usize {
    (index as u64 * side as u64 / count as u64) as usize
}

/// What all slices of the stream share.
pub struct Shared {
    pub transitions: Transitions,
    pub model: Model,
    pub bit_depth: u8,
    pub sampling: Sampling,
    pub is_rgb: bool,
    pub has_alpha: bool,
}

impl Shared {
    /// What each kind of plane knows before a key picture.
    fn states(&self) -> Vec<Vec<[u8; CONTEXT_SIZE]>> {
        let kinds = if self.has_alpha { ALPHA + 1 } else { CHROMA + 1 };
        (0..kinds).map(|_| self.model.states()).collect()
    }
}

pub struct SliceCoder {
    index: u32,
    raster: Raster,
    /// What each kind of plane has learned since the last key picture.
    states: Vec<Vec<[u8; CONTEXT_SIZE]>>,
}

impl SliceCoder {
    pub fn new(index: u32, raster: Raster, shared: &Shared) -> Self {
        Self {
            index,
            raster,
            states: shared.states(),
        }
    }

    /// The slice with its footer; the first one begins with the mark of a key picture.
    pub fn code<S: Copy + Into<i32>>(&mut self, frame: &Frame<S>, is_key: bool, shared: &Shared) -> Vec<u8> {
        let mut coder = RangeEncoder::new(&shared.transitions);
        if self.index == 0 {
            coder.put_bit(&mut INITIAL_STATE.clone(), is_key);
        }
        if is_key {
            self.states = shared.states();
        }
        self.write_header(&mut coder);
        let (column, row) = self.place();
        let edges = |index, side, count| [index, index + 1].map(|index| start(index, side, count));
        let across = edges(column, frame.width, self.raster.columns);
        let down = edges(row, frame.height, self.raster.rows);
        let chroma_width = shared.sampling.chroma_size(frame.width, frame.height).0;
        let (step_x, step_y) = shared.sampling.steps();
        let steps = [step_x as usize, step_y as usize];
        let luma_width = across[1] - across[0];
        if shared.is_rgb {
            let rows = (down[0]..down[1]).map(|y| {
                let start = y * frame.width as usize + across[0];
                let part = start..start + luma_width;
                let colors = frame.planes.each_ref().map(|plane| &plane[part.clone()]);
                (colors, frame.alpha.as_ref().map(|alpha| &alpha[part]))
            });
            write_colors(&mut coder, shared, &mut self.states, luma_width, rows);
            return finished(coder);
        }
        for (plane, samples) in frame.planes.iter().chain(&frame.alpha).enumerate() {
            let kind = KIND_OF_PLANE[plane];
            let (stride, first, [width, height]) = if kind == CHROMA {
                let size = [
                    (across[1] - across[0]).div_ceil(steps[0]),
                    (down[1] - down[0]).div_ceil(steps[1]),
                ];
                (chroma_width, [across[0] / steps[0], down[0] / steps[1]], size)
            } else {
                (
                    frame.width as usize,
                    [across[0], down[0]],
                    [across, down].map(|[from, to]| to - from),
                )
            };
            let rows = samples.chunks_exact(stride).skip(first[1]).take(height);
            let rows = rows.map(|row| &row[first[0]..][..width]);
            let states = &mut self.states[kind];
            write_plane(&mut coder, &shared.model, states, shared.bit_depth, width, rows);
        }
        finished(coder)
    }

    const fn place(&self) -> (u32, u32) {
        (self.index % self.raster.columns, self.index / self.raster.columns)
    }

    fn write_header(&self, coder: &mut RangeEncoder<'_>) {
        const FIRST_TABLE: i32 = 0;
        const UNKNOWN_ASPECT: [i32; 2] = [0; 2];
        let mut state = [INITIAL_STATE; CONTEXT_SIZE];
        let (column, row) = self.place();
        let place = [column as i32, row as i32, 0, 0];
        let tables = self.states.iter().map(|_| FIRST_TABLE);
        let values = place.into_iter().chain(tables).chain([PROGRESSIVE]);
        for value in values.chain(UNKNOWN_ASPECT) {
            coder.put_symbol(&mut state, value, false);
        }
    }
}

/// The slice with its footer.
fn finished(coder: RangeEncoder<'_>) -> Vec<u8> {
    let mut slice = coder.finish();
    slice.extend_from_slice(&(slice.len() as u32).to_be_bytes()[1..]);
    slice.push(NO_ERROR);
    checksum::append(&mut slice);
    slice
}

/// Codes the samples of a plane, or the part of it that belongs to a slice.
pub fn write_plane<'a, S: Copy + Into<i32> + 'a>(
    coder: &mut RangeEncoder<'_>,
    model: &Model,
    states: &mut [[u8; CONTEXT_SIZE]],
    bit_depth: u8,
    width: usize,
    rows: impl Iterator<Item = &'a [S]>,
) {
    let mut lines = Lines::new(width, bit_depth.into(), u32::from(bit_depth) == u16::BITS);
    for row in rows {
        lines.write(coder, model, states, row.iter().map(|&sample| sample.into()));
    }
}

/// Codes green, blue and red as brightness and two differences, a row of each in turn, and then of transparency: RFC 9043, section 3.7.2.
fn write_colors<'a, S: Copy + Into<i32> + 'a>(
    coder: &mut RangeEncoder<'_>,
    shared: &Shared,
    states: &mut [Vec<[u8; CONTEXT_SIZE]>],
    width: usize,
    rows: impl Iterator<Item = ([&'a [S]; 3], Option<&'a [S]>)>,
) {
    /// The differences need one bit more.
    const MORE_BITS: u32 = 1;
    let (model, bit_depth) = (&shared.model, shared.bit_depth);
    // section 3.7.2.1: green and blue change places in all files with samples of these depths and without transparency
    let is_swapped = (9..=15).contains(&bit_depth) && !shared.has_alpha;
    let offset = 1_i32 << bit_depth;
    let new_lines = || Lines::new(width, u32::from(bit_depth) + MORE_BITS, false);
    let mut lines = [(); 3].map(|()| new_lines());
    let mut lines_of_alpha = new_lines();
    let mut coded = [(); 3].map(|()| Vec::with_capacity(width));
    for ([green, blue, red], alpha) in rows {
        coded.iter_mut().for_each(Vec::clear);
        let colors = green.iter().zip(blue).zip(red);
        for ((&green, &blue), &red) in colors {
            let [green, blue, red]: [i32; 3] = [green, blue, red].map(Into::into);
            let (base, other) = if is_swapped { (blue, green) } else { (green, blue) };
            let differences = [other - base, red - base];
            let brightness = base + ((differences[0] + differences[1]) >> 2);
            for (row, value) in coded
                .iter_mut()
                .zip([brightness, differences[0] + offset, differences[1] + offset])
            {
                row.push(value);
            }
        }
        for (index, (lines, row)) in lines.iter_mut().zip(&coded).enumerate() {
            lines.write(coder, model, &mut states[KIND_OF_PLANE[index]], row.iter().copied());
        }
        if let Some(alpha) = alpha {
            let samples = alpha.iter().map(|&sample| sample.into());
            lines_of_alpha.write(coder, model, &mut states[ALPHA], samples);
        }
    }
}

/// The last three rows of a plane with their borders, the current one first.
struct Lines {
    rows: [Vec<i32>; 3],
    width: usize,
    /// Bits above those of a sample as it is coded.
    unused_bits: u32,
    /// Prediction takes the samples for signed numbers of 16 bits, RFC 9043, section 3.3.1.
    is_signed: bool,
}

impl Lines {
    fn new(width: usize, bits: u32, is_signed: bool) -> Self {
        Self {
            rows: std::array::from_fn(|_| vec![0; width + BORDER + 1]),
            width,
            unused_bits: i32::BITS - bits,
            is_signed,
        }
    }

    fn write(
        &mut self,
        coder: &mut RangeEncoder<'_>,
        model: &Model,
        states: &mut [[u8; CONTEXT_SIZE]],
        row: impl Iterator<Item = i32>,
    ) {
        let (width, unused_bits, is_signed) = (self.width, self.unused_bits, self.is_signed);
        self.rows.rotate_right(1);
        let [current, above, above_that] = &mut self.rows;
        for (line, sample) in current[BORDER..].iter_mut().zip(row) {
            *line = sample;
        }
        current[BORDER - 1] = above[BORDER];
        above[BORDER + width] = above[BORDER + width - 1];
        let (mut far_left, mut left) = (current[0], current[1]);
        let (mut top_left, mut top) = (above[1], above[2]);
        let samples = current[BORDER..][..width].iter();
        let above = &above[BORDER + 1..][..width];
        let far_above = &above_that[BORDER..][..width];
        for ((&sample, &top_right), &far_top) in samples.zip(above).zip(far_above) {
            let context = model.context([
                left - top_left,
                top_left - top,
                top - top_right,
                far_left - left,
                far_top - top,
            ]);
            let sign = context >> (i32::BITS - 1);
            let predicted = if is_signed {
                let [left, top, top_left] = [left, top, top_left].map(|sample| (sample ^ SIGN_16) - SIGN_16);
                median(left, top, left + top - top_left)
            } else {
                median(left, top, left + top - top_left)
            };
            let difference = sample - predicted;
            let folded = ((difference ^ sign) - sign) << unused_bits >> unused_bits;
            coder.put_symbol(&mut states[context.unsigned_abs() as usize], folded, true);
            (far_left, left) = (left, sample);
            (top_left, top) = (top, top_right);
        }
    }
}

fn median(a: i32, b: i32, c: i32) -> i32 {
    a.max(b.min(c)).min(b.max(c))
}
