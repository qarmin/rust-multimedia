//! The macroblocks of a slice: the choice of their prediction, their residual and their syntax.

use crate::encoders::{
    common::blocks::{
        self, BLOCKS, BitWriter, Block, Kind, LUMA_BLOCKS, MB, Movement, NO_PREDICTION, Picture, Samples, Seeker,
        Vector, averaged, block_origin, predict, put_samples,
    },
    mpeg2::{
        coder::Shared,
        motion::put_vector,
        quant::{dequantize_inter, dequantize_intra, mismatch_control, written_code},
        tables,
        vlc::{Levels, put_code},
    },
};

const QUANTIZER_BITS: u32 = 5;
/// Rows of macroblocks that a start code can tell apart; pictures with more have the upper bits of the number behind it.
const MOST_SIMPLE_ROWS: usize = 175;
const LOWER_ROW_BITS: u32 = 7;
const UPPER_ROW_BITS: u32 = 3;
/// Rough price of an intra macroblock against an inter one, in the units of a sum of differences.
const INTRA_BIAS: i32 = 300;
/// Squared error that a bit of the levels is worth, for a quantiser of one; it grows with the square of the quantiser.
const BIT_WORTH: f64 = 0.75;
/// Bits by which the codes of the types of macroblocks in pictures between others differ: forward, backward, both.
const TYPE_BITS: [i32; 3] = [4, 3, 2];

/// Vectors into the pictures before and after.
type Motion = [Option<Vector>; 2];

const fn flags(motion: Motion) -> u8 {
    let [before, after] = motion;
    let forward = if before.is_some() { tables::FORWARD } else { 0 };
    let backward = if after.is_some() { tables::BACKWARD } else { 0 };
    forward | backward
}

/// Chroma vectors are half of the luma ones, rounded towards zero.
const fn chroma_vector(vector: Vector) -> Vector {
    [vector[0] / 2, vector[1] / 2]
}

struct Residual {
    levels: [Block; BLOCKS],
    coded: [bool; BLOCKS],
    rebuilt: Samples,
}

impl Residual {
    /// Coded blocks, the first one in the highest of six bits.
    fn pattern(&self) -> u8 {
        self.coded
            .iter()
            .fold(0, |pattern, &is_coded| pattern << 1 | u8::from(is_coded))
    }
}

pub struct SliceCoder<'a> {
    shared: &'a Shared<'a>,
    row: usize,
    pub out: BitWriter,
    /// The row of macroblocks alone.
    pub recon: Picture,
    pub movements: Vec<Movement>,
    dc: [i32; 3],
    /// Vectors that the next ones are predicted from.
    predictors: [Vector; 2],
    /// The motion of the macroblock before, unless it was an intra one.
    motion: Option<Motion>,
    skipped: usize,
}

impl<'a> SliceCoder<'a> {
    pub fn new(shared: &'a Shared<'a>, row: usize) -> Self {
        let columns = shared.source.columns;
        Self {
            shared,
            row,
            out: BitWriter::default(),
            recon: Picture::new(columns, 1),
            movements: Vec::with_capacity(columns),
            dc: [shared.dc_precision.middle(); 3],
            predictors: [[0; 2]; 2],
            motion: None,
            skipped: 0,
        }
    }

    pub fn code(&mut self) {
        if self.shared.source.rows > MOST_SIMPLE_ROWS {
            let lower = self.row & ((1 << LOWER_ROW_BITS) - 1);
            self.out.start_code(1 + lower as u8);
            self.out.put((self.row >> LOWER_ROW_BITS) as u32, UPPER_ROW_BITS);
        } else {
            self.out.start_code(1 + self.row as u8);
        }
        self.out.put(written_code(self.shared.code), QUANTIZER_BITS);
        self.out.flag(false);
        for column in 0..self.shared.source.columns {
            match self.choose(column) {
                Some(motion) => self.predicted_macroblock(column, motion),
                None => self.intra_macroblock(column),
            }
        }
        self.out.align();
    }

    /// The motion of a macroblock, or none when it is better coded alone.
    fn choose(&self, column: usize) -> Option<Motion> {
        let shared = self.shared;
        let place = (column * MB, self.row * MB);
        let target = shared.source.planes[0].block(place.0, place.1);
        let found = |direction: usize, reference: &Picture| {
            Seeker {
                reference: &reference.planes[0],
                target: &target,
                origin: place,
                predictor: self.predictors[direction],
                bit_price: shared.vector_bit_price,
                reach: shared.reach,
            }
            .choose(shared.fields[direction][self.row * shared.source.columns + column])
        };
        let (motion, cost) = match shared.kind {
            Kind::Key => return None,
            Kind::Predicted(before) => {
                let (vector, cost) = found(0, &before.picture);
                ([Some(vector), None], cost)
            }
            Kind::Between([before, after]) => {
                let (forward, forward_cost) = found(0, &before.picture);
                let (backward, backward_cost) = found(1, &after.picture);
                let predictions = [(&before.picture, forward), (&after.picture, backward)]
                    .map(|(picture, vector)| picture.planes[0].predict::<MB>(place.0, place.1, vector, false));
                let mean = blocks::average(&predictions[0], &predictions[1]);
                let vector_bits = blocks::vector_bits(forward, self.predictors[0])
                    + blocks::vector_bits(backward, self.predictors[1]);
                let price = shared.vector_bit_price;
                let choices = [
                    ([Some(forward), None], forward_cost + price * TYPE_BITS[0]),
                    ([None, Some(backward)], backward_cost + price * TYPE_BITS[1]),
                    (
                        [Some(forward), Some(backward)],
                        blocks::sad(&target, &mean, i32::MAX) + price * (vector_bits + TYPE_BITS[2]),
                    ),
                ];
                let mut best = choices[0];
                for choice in choices {
                    if choice.1 < best.1 {
                        best = choice;
                    }
                }
                best
            }
        };
        (cost <= blocks::deviation(&target) + INTRA_BIAS).then_some(motion)
    }

    fn prediction(&self, column: usize, motion: Motion) -> Samples {
        let references = match self.shared.kind {
            Kind::Key => [None, None],
            Kind::Predicted(before) => [Some(before), None],
            Kind::Between([before, after]) => [Some(before), Some(after)],
        };
        let mut parts = references.into_iter().zip(motion).filter_map(|(reference, vector)| {
            let (picture, vector) = (&reference?.picture, vector?);
            Some(predict(
                picture,
                (column, self.row),
                [vector; LUMA_BLOCKS],
                chroma_vector(vector),
                false,
            ))
        });
        match (parts.next(), parts.next()) {
            (Some(a), Some(b)) => averaged(&a, &b),
            (Some(only), None) => only,
            _ => [NO_PREDICTION; BLOCKS],
        }
    }

    fn levels(&self, coefficients: &Block, start: usize) -> Block {
        let code = self.shared.code;
        let coding = Levels {
            book: if start == 0 {
                self.shared.book
            } else {
                self.shared.intra_book
            },
            code,
            start,
        };
        blocks::choose_levels(coefficients, &coding, BIT_WORTH * f64::from(code * code))
    }

    fn put_increment(&mut self) {
        while self.skipped >= usize::from(tables::ESCAPE_INCREMENT) {
            put_code(&mut self.out, &tables::ADDRESS_INCREMENTS, tables::ESCAPE_INCREMENT);
            self.skipped -= usize::from(tables::ESCAPE_INCREMENT);
        }
        put_code(&mut self.out, &tables::ADDRESS_INCREMENTS, self.skipped as u8);
        self.skipped = 0;
    }

    fn put_type(&mut self, flags: u8) {
        let types: &[tables::Code<u8>] = match self.shared.kind {
            Kind::Key => &tables::INTRA_TYPES,
            Kind::Predicted(_) => &tables::PREDICTED_TYPES,
            Kind::Between(_) => &tables::BIDIRECTIONAL_TYPES,
        };
        put_code(&mut self.out, types, flags);
    }

    fn put_dc(&mut self, block: usize, level: i32) {
        let component = block.saturating_sub(LUMA_BLOCKS - 1);
        let difference = level - self.dc[component];
        self.dc[component] = level;
        let table = if block < LUMA_BLOCKS {
            &tables::LUMA_DC_SIZES[..]
        } else {
            &tables::CHROMA_DC_SIZES[..]
        };
        let size = 32 - difference.unsigned_abs().leading_zeros();
        put_code(&mut self.out, table, size as u8);
        if size > 0 {
            let raw = if difference < 0 {
                difference + (1 << size) - 1
            } else {
                difference
            };
            self.out.put(raw as u32, size);
        }
    }

    fn intra_macroblock(&mut self, column: usize) {
        let code = self.shared.code;
        let step = self.shared.dc_precision.step();
        let mut levels = [[0_i32; 64]; BLOCKS];
        let mut dc_levels = [0; BLOCKS];
        let mut rebuilt = [NO_PREDICTION; BLOCKS];
        for block in 0..BLOCKS {
            let (plane, x, y) = block_origin(block, column, self.row);
            let coefficients = blocks::forward(&blocks::numbers(&self.shared.source.planes[plane].block(x, y)));
            dc_levels[block] = (coefficients[0] + step / 2)
                .div_euclid(step)
                .clamp(0, self.shared.dc_precision.largest());
            levels[block] = self.levels(&coefficients, 1);
            let mut dequantized = [0; 64];
            dequantized[0] = dc_levels[block] * step;
            for index in 1..64 {
                dequantized[index] = dequantize_intra(levels[block][index], code);
            }
            mismatch_control(&mut dequantized);
            rebuilt[block] = blocks::rebuild(&NO_PREDICTION, &blocks::inverse(&dequantized));
        }
        self.put_increment();
        self.put_type(tables::INTRA);
        for block in 0..BLOCKS {
            self.put_dc(block, dc_levels[block]);
            self.shared.intra_book.write_block(&mut self.out, &levels[block], 1);
        }
        put_samples(&mut self.recon, (column, 0), &rebuilt);
        self.predictors = [[0; 2]; 2];
        self.motion = None;
        self.movements.push(Movement::default());
    }

    fn residual(&self, column: usize, prediction: &Samples) -> Residual {
        let mut residual = Residual {
            levels: [[0; 64]; BLOCKS],
            coded: [false; BLOCKS],
            rebuilt: *prediction,
        };
        for block in 0..BLOCKS {
            let (plane, x, y) = block_origin(block, column, self.row);
            let source = self.shared.source.planes[plane].block(x, y);
            let coefficients = blocks::forward(&blocks::difference(&source, &prediction[block]));
            let levels = self.levels(&coefficients, 0);
            if levels.iter().all(|&level| level == 0) {
                continue;
            }
            let mut dequantized = levels.map(|level| dequantize_inter(level, self.shared.code));
            mismatch_control(&mut dequantized);
            residual.levels[block] = levels;
            residual.coded[block] = true;
            residual.rebuilt[block] = blocks::rebuild(&prediction[block], &blocks::inverse(&dequantized));
        }
        residual
    }

    /// Whether a decoder makes the same of a macroblock without residual that is not sent.
    fn is_implied(&self, column: usize, motion: Motion) -> bool {
        let is_edge = column == 0 || column + 1 == self.shared.source.columns;
        let implied = match self.shared.kind {
            Kind::Between(_) => self.motion,
            _ => Some([Some([0; 2]), None]),
        };
        !is_edge && implied == Some(motion)
    }

    fn predicted_macroblock(&mut self, column: usize, motion: Motion) {
        let prediction = self.prediction(column, motion);
        let residual = self.residual(column, &prediction);
        let has_residual = residual.pattern() != 0;
        self.dc = [self.shared.dc_precision.middle(); 3];
        let is_skipped = !has_residual && self.is_implied(column, motion);
        let is_between = matches!(self.shared.kind, Kind::Between(_));
        if is_skipped {
            self.skipped += 1;
            if !is_between {
                self.predictors = [[0; 2]; 2];
            }
        } else {
            self.put_motion(motion, has_residual, is_between);
        }
        if has_residual {
            put_code(&mut self.out, &tables::PATTERNS, residual.pattern());
            for block in (0..BLOCKS).filter(|&block| residual.coded[block]) {
                self.shared.book.write_block(&mut self.out, &residual.levels[block], 0);
            }
        }
        put_samples(&mut self.recon, (column, 0), &residual.rebuilt);
        self.motion = Some(motion);
        self.movements.push(Movement {
            vectors: [motion[0].unwrap_or_default(); LUMA_BLOCKS],
            is_skipped,
        });
    }

    /// Everything of a macroblock before its residual.
    fn put_motion(&mut self, motion: Motion, has_residual: bool, is_between: bool) {
        self.put_increment();
        let pattern = if has_residual { tables::PATTERN } else { 0 };
        // in a predicted picture no vector stands for one of zero when there is a residual
        if !is_between && motion[0] == Some([0; 2]) && has_residual {
            self.put_type(pattern);
            self.predictors = [[0; 2]; 2];
            return;
        }
        self.put_type(flags(motion) | pattern);
        for (direction, vector) in motion.into_iter().enumerate() {
            if let Some(vector) = vector {
                let ranges = self.shared.ranges.0[direction];
                put_vector(&mut self.out, vector, self.predictors[direction], ranges);
                self.predictors[direction] = vector;
            }
        }
    }
}
