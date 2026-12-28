//! One picture, written and reconstructed as a decoder will.

use crate::encoders::{
    common::blocks::{
        self, Area, BLOCKS, BitWriter, Block, Event, Kind, LUMA_BLOCKS, Movement, Picture, PictureCoder, Reach,
        Reference, Samples, Task, Vector, block_origin, put_samples,
    },
    mpeg4::{
        header::{Layer, PictureHeader},
        intra::Edge,
        motion::{LARGEST_RANGE, Quarters, range_of, reach},
        quant::{dequantize, quantizer_of_qp},
        tables::ZIGZAG,
        vlc::{Codebooks, Levels, NOTHING},
    },
};

/// Squared error that a bit of the levels is worth, for a quantiser of one; it grows with the square of the quantiser.
const BIT_WORTH: f64 = 0.75;
/// Sum of differences that a bit of a vector is worth, for a quantiser of one.
const VECTOR_BIT_WORTH: f64 = 1.25;

/// Codes the pictures of a stream. The header of the stream stands before every key picture.
pub struct Coder {
    pub books: Codebooks,
    pub layer: Layer,
    pub header: Vec<u8>,
}

/// What a macroblock leaves to those after it.
#[derive(Clone, Copy, Default)]
pub struct MbInfo {
    pub intra: bool,
    /// The DC coefficient of each block as the neighbours predict from it.
    pub dc: [i16; BLOCKS],
    pub vectors: Quarters,
    pub is_skipped: bool,
}

/// A picture that is being coded.
pub struct Canvas<'a> {
    pub source: &'a Picture,
    pub kind: Kind<'a>,
    /// In the order of showing.
    pub number: i64,
    pub books: &'a Codebooks,
    pub quantizer: i32,
    /// Where each macroblock is found in the pictures before and after this one.
    pub fields: [Vec<Vector>; 2],
    /// Codes of the ranges of vectors into both.
    pub ranges: [u32; 2],
    pub round_down: bool,
    pub vector_bit_price: i32,
    /// The vectors that quarters of macroblocks may have.
    pub quarters_reach: Reach,
    pub out: BitWriter,
    pub recon: Picture,
    pub infos: Vec<MbInfo>,
    pub edges: Vec<[Edge; BLOCKS]>,
}

/// What a prediction of a macroblock misses.
pub struct Residual {
    levels: [Block; BLOCKS],
    pub coded: [bool; BLOCKS],
    pub rebuilt: Samples,
}

impl Residual {
    pub fn is_empty(&self) -> bool {
        self.coded.iter().all(|&is_coded| !is_coded)
    }
}

/// The events of a block from the scan position `start`, or none when everything there is zero.
pub fn events(levels: &Block, start: usize, scan: &[u8; 64]) -> Vec<Event> {
    let nonzero: Vec<(usize, i32)> = (start..64)
        .filter_map(|index| {
            let level = levels[usize::from(scan[index])];
            (level != 0).then_some((index, level))
        })
        .collect();
    let mut previous = start;
    let mut out = Vec::with_capacity(nonzero.len());
    for (position, &(index, level)) in nonzero.iter().enumerate() {
        out.push(Event {
            index,
            is_last: position + 1 == nonzero.len(),
            run: index - previous,
            level,
        });
        previous = index + 1;
    }
    out
}

/// Which of the luma blocks are coded, the first one in the highest of four bits.
pub fn luma_pattern(coded: [bool; BLOCKS]) -> u8 {
    coded[..LUMA_BLOCKS]
        .iter()
        .fold(0, |pattern, &is_coded| pattern << 1 | u8::from(is_coded))
}

pub fn chroma_pattern(coded: [bool; BLOCKS]) -> u8 {
    u8::from(coded[LUMA_BLOCKS]) << 1 | u8::from(coded[LUMA_BLOCKS + 1])
}

impl<'a> Canvas<'a> {
    fn new(coder: &'a Coder, task: &Task<'a>) -> Self {
        let quantizer = quantizer_of_qp(task.qp);
        let vector_bit_price = (VECTOR_BIT_WORTH * f64::from(quantizer)) as i32;
        let fields = task.motion_fields(vector_bit_price, reach(LARGEST_RANGE));
        let (columns, rows) = (task.source.columns, task.source.rows);
        let ranges = [range_of(&fields[0]), range_of(&fields[1])];
        Self {
            source: task.source,
            kind: task.kind,
            number: task.number,
            books: &coder.books,
            quantizer,
            ranges,
            quarters_reach: Reach {
                area: Area::Before([coder.layer.width as i32, coder.layer.height as i32]),
                ..reach(ranges[0])
            },
            fields,
            round_down: matches!(task.kind, Kind::Predicted(before) if !before.round_down),
            vector_bit_price,
            out: BitWriter::default(),
            recon: Picture::new(columns, rows),
            infos: vec![MbInfo::default(); columns * rows],
            edges: vec![[Edge::default(); BLOCKS]; columns * rows],
        }
    }

    fn code(&mut self) {
        for row in 0..self.source.rows {
            // vectors of the macroblock before, into both pictures
            let mut predictors = [[0; 2]; 2];
            for column in 0..self.source.columns {
                match self.kind {
                    Kind::Key => self.intra_macroblock((column, row), false),
                    Kind::Predicted(before) => self.predicted_macroblock((column, row), before),
                    Kind::Between(around) => self.macroblock_between((column, row), around, &mut predictors),
                }
            }
        }
        self.out.stuff();
    }

    pub const fn index(&self, (column, row): (usize, usize)) -> usize {
        row * self.source.columns + column
    }

    pub fn info(&self, column: isize, row: isize) -> Option<MbInfo> {
        let (columns, rows) = (self.source.columns as isize, self.source.rows as isize);
        ((0..columns).contains(&column) && (0..rows).contains(&row))
            .then(|| self.infos[(row * columns + column) as usize])
    }

    /// Squared error that a bit is worth.
    pub fn bit_worth(&self) -> f64 {
        BIT_WORTH * f64::from(self.quantizer * self.quantizer)
    }

    pub fn residual(&self, (column, row): (usize, usize), prediction: &Samples) -> Residual {
        let mut residual = Residual {
            levels: [[0; 64]; BLOCKS],
            coded: [false; BLOCKS],
            rebuilt: *prediction,
        };
        let coding = Levels {
            book: &self.books.inter,
            quantizer: self.quantizer,
            start: 0,
            scan: &ZIGZAG,
            expected: &NOTHING,
        };
        for block in 0..BLOCKS {
            let (plane, x, y) = block_origin(block, column, row);
            let source = self.source.planes[plane].block(x, y);
            let coefficients = blocks::forward(&blocks::difference(&source, &prediction[block]));
            let levels = blocks::choose_levels(&coefficients, &coding, self.bit_worth());
            if levels.iter().any(|&level| level != 0) {
                let dequantized = levels.map(|level| dequantize(level, self.quantizer));
                residual.levels[block] = levels;
                residual.coded[block] = true;
                residual.rebuilt[block] = blocks::rebuild(&prediction[block], &blocks::inverse(&dequantized));
            }
        }
        residual
    }

    /// Writes the levels of a residual and keeps what a decoder shows.
    pub fn put_residual(&mut self, place: (usize, usize), residual: &Residual) {
        for block in (0..BLOCKS).filter(|&block| residual.coded[block]) {
            for event in events(&residual.levels[block], 0, &ZIGZAG) {
                self.books.inter.write(&mut self.out, event);
            }
        }
        put_samples(&mut self.recon, place, &residual.rebuilt);
    }
}

impl PictureCoder for Coder {
    fn code(&self, task: Task<'_>) -> (Vec<u8>, Reference) {
        let mut canvas = Canvas::new(self, &task);
        if matches!(task.kind, Kind::Key) {
            self.header.iter().for_each(|&byte| canvas.out.put(u32::from(byte), 8));
        }
        let header = PictureHeader {
            number: task.number,
            kind: task.kind,
            round_down: canvas.round_down,
            quantizer: canvas.quantizer as u32,
            ranges: canvas.ranges,
        };
        header.write(&mut canvas.out, self.layer);
        canvas.code();
        let movement = |info: &MbInfo| Movement {
            vectors: info.vectors,
            is_skipped: info.is_skipped,
        };
        let result = Reference {
            number: task.number,
            picture: canvas.recon,
            // the first predicted picture after a key picture rounds up
            round_down: canvas.round_down || matches!(task.kind, Kind::Key),
            movements: canvas.infos.iter().map(movement).collect(),
        };
        (canvas.out.into_bytes(), result)
    }
}
