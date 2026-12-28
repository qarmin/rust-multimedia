//! One picture: a slice per row of macroblocks, written and reconstructed as a decoder will.

use std::thread;

use crate::encoders::{
    common::blocks::{BitWriter, Kind, Movement, Picture, PictureCoder, Reference, Task, Vector},
    mpeg2::{
        header::{self, PictureHeader, Ranges},
        motion::{Reach, reach},
        quant::{self, DcPrecision},
        slice::SliceCoder,
        vlc::Coefficients,
    },
};

/// Sum of differences that a bit of a vector is worth, for a quantiser of one.
const VECTOR_BIT_WORTH: f64 = 1.25;

/// Quantiser scale code from which on intra blocks are smaller with the first table: about 10 percent at the coarsest ones, as the second
/// table is up to 13 percent at the finest.
const CODE_FOR_FIRST_TABLE: i32 = 13;

/// Codes the pictures of a stream. The header of the sequence stands before every key picture.
pub struct Coder {
    pub book: Coefficients,
    pub intra_book: Coefficients,
    pub header: Vec<u8>,
}

/// What all slices of a picture have in common.
pub struct Shared<'a> {
    pub source: &'a Picture,
    pub kind: Kind<'a>,
    /// Half of the quantiser scale, see [`quant::code_of_qp`].
    pub code: i32,
    pub book: &'a Coefficients,
    /// The table for intra blocks, which may be the same.
    pub intra_book: &'a Coefficients,
    pub has_second_table: bool,
    pub dc_precision: DcPrecision,
    /// Where each macroblock is found in the pictures before and after this one.
    pub fields: [Vec<Vector>; 2],
    pub ranges: Ranges,
    pub reach: Reach,
    pub vector_bit_price: i32,
}

/// A slice that was coded.
struct Row {
    data: Vec<u8>,
    recon: Picture,
    movements: Vec<Movement>,
}

impl<'a> Shared<'a> {
    fn new(coder: &'a Coder, task: &Task<'a>) -> Self {
        let code = quant::code_of_qp(task.qp);
        let has_second_table = code < CODE_FOR_FIRST_TABLE;
        let vector_bit_price = (VECTOR_BIT_WORTH * f64::from(code)) as i32;
        let reach = reach();
        let fields = task.motion_fields(vector_bit_price, reach);
        Self {
            source: task.source,
            kind: task.kind,
            code,
            book: &coder.book,
            intra_book: if has_second_table {
                &coder.intra_book
            } else {
                &coder.book
            },
            has_second_table,
            dc_precision: DcPrecision::for_code(code),
            ranges: Ranges::of(&fields),
            fields,
            reach,
            vector_bit_price,
        }
    }

    fn row(&self, row: usize) -> Row {
        let mut slice = SliceCoder::new(self, row);
        slice.code();
        Row {
            data: slice.out.into_bytes(),
            recon: slice.recon,
            movements: slice.movements,
        }
    }

    /// All slices in their order; how many threads share them changes nothing.
    fn rows(&self, threads: usize) -> Vec<Row> {
        let rows = self.source.rows;
        if threads < 2 {
            return (0..rows).map(|row| self.row(row)).collect();
        }
        let share = rows.div_ceil(threads);
        thread::scope(|scope| {
            #[expect(
                clippy::needless_collect,
                reason = "all threads begin before the first one is waited for"
            )]
            let workers: Vec<_> = (0..rows)
                .step_by(share)
                .map(|first| {
                    let part = first..(first + share).min(rows);
                    scope.spawn(move || part.map(|row| self.row(row)).collect::<Vec<_>>())
                })
                .collect();
            workers
                .into_iter()
                .flat_map(|worker| worker.join().expect("no panic in the other threads"))
                .collect()
        })
    }
}

impl PictureCoder for Coder {
    fn code(&self, task: Task<'_>) -> (Vec<u8>, Reference) {
        let shared = Shared::new(self, &task);
        let mut out = BitWriter::default();
        if matches!(task.kind, Kind::Key) {
            self.header.iter().for_each(|&byte| out.put(u32::from(byte), 8));
            header::group_header(&mut out);
        }
        let header = PictureHeader {
            index: (task.number - task.last_key) as u64,
            kind: task.kind,
            ranges: shared.ranges,
            dc_precision: shared.dc_precision,
            has_second_table: shared.has_second_table,
            has_coarse_scale: quant::is_coarse(shared.code),
        };
        header.write(&mut out);
        let mut data = out.into_bytes();
        let mut picture = Picture::new(task.source.columns, 0);
        picture.rows = task.source.rows;
        let mut movements = Vec::with_capacity(picture.columns * picture.rows);
        for row in shared.rows(task.threads) {
            data.extend(row.data);
            movements.extend(row.movements);
            for (all, part) in picture.planes.iter_mut().zip(row.recon.planes) {
                all.height += part.height;
                all.samples.extend(part.samples);
            }
        }
        let result = Reference {
            number: task.number,
            picture,
            round_down: false,
            movements,
        };
        (data, result)
    }
}
