//! One picture as one slice. The macroblocks are decided in rows that follow each other two macroblocks apart, on several threads, and written in
//! order afterwards. A row has only the contexts of itself and of the beginnings of the rows above to count bits with, so the result does not
//! depend on the number of threads.

use std::{
    sync::{
        OnceLock,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use super::{
    bits::BitWriter,
    cabac::{Cabac, Contexts, Sink},
    cavlc_syntax,
    decide::{Borders, Habits, Input, decide},
    effort::Effort,
    motion::{Around, MbInfo},
    picture::{Border, CHROMA_MB, LUMA, MB, Picture, Samples},
    reference::{Movement, Stored},
    syntax::{Macroblock, Setting, write_macroblock},
};

/// Macroblocks of a row after which the next row takes over the contexts.
const HEAD_START: usize = 2;

pub(super) struct Slice<'a> {
    pub(super) source: &'a Picture,
    /// Position among the pictures as they are shown.
    pub(super) number: i64,
    /// The pictures a macroblock may be predicted from, in the order of both lists.
    pub(super) lists: [&'a [Stored]; 2],
    /// Quantiser of the slice and of every macroblock, in raster order.
    pub(super) qp: i32,
    pub(super) qps: &'a [i32],
    pub(super) contexts: Contexts,
    pub(super) cabac: bool,
    pub(super) habits: Habits,
    pub(super) effort: Effort,
}

/// A decided macroblock with what those around it need: its lowest samples before the loop filter.
struct Cell {
    mb: Macroblock,
    info: MbInfo,
    luma: [u8; MB],
    chroma: [[u8; CHROMA_MB]; 2],
}

/// The part of the reconstruction that one row of macroblocks fills.
type Planes = [Vec<u8>; 3];

/// The rows of a picture on their way. Nothing in a place tells that the thread panicked which had to fill it.
pub(super) struct Rows {
    width: usize,
    height: usize,
    cells: Vec<OnceLock<Option<Cell>>>,
    /// The contexts with which the row below starts.
    starts: Vec<OnceLock<Option<Contexts>>>,
    /// The picture before the loop filter, as a decoder has it.
    samples: Vec<OnceLock<Option<Planes>>>,
    next: AtomicUsize,
}

fn wait_for<T>(place: &OnceLock<Option<T>>) -> &T {
    place.wait().as_ref().expect("no other thread panicked")
}

/// Releases the threads that wait for a row when the one that decides it panics; they panic in turn instead of waiting for ever.
struct RowGuard<'a> {
    rows: &'a Rows,
    row: usize,
}

impl Drop for RowGuard<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            let Rows { width, cells, .. } = self.rows;
            self.rows.starts[self.row].get_or_init(|| None);
            self.rows.samples[self.row].get_or_init(|| None);
            for cell in &cells[self.row * width..][..*width] {
                cell.get_or_init(|| None);
            }
        }
    }
}

impl Rows {
    pub(super) fn new(width: usize, height: usize) -> Self {
        fn places<T>(count: usize) -> Vec<OnceLock<Option<T>>> {
            (0..count).map(|_| OnceLock::new()).collect()
        }
        Self {
            width,
            height,
            cells: places(width * height),
            starts: places(height),
            samples: places(height),
            next: AtomicUsize::new(0),
        }
    }

    /// Whether one thread more than these finds something to do.
    pub(super) fn has_room(&self, threads: usize) -> bool {
        threads < self.width.div_ceil(HEAD_START) && self.next.load(Ordering::Relaxed) < self.height
    }

    /// The picture before the loop filter and what the filter needs of the macroblocks, once all are decided.
    pub(super) fn picture(&self, slice: &Slice) -> (Picture, Vec<MbInfo>) {
        let mut picture = Picture {
            mb_width: self.width,
            mb_height: self.height,
            planes: [LUMA, 1, 2].map(|plane| {
                let side = Picture::size(plane);
                Vec::with_capacity(self.width * self.height * side * side)
            }),
        };
        for samples in &self.samples {
            for (plane, samples) in picture.planes.iter_mut().zip(wait_for(samples)) {
                plane.extend_from_slice(samples);
            }
        }
        let mut last_qp = slice.qp;
        let infos = self.cells.iter().zip(slice.qps).map(|(cell, &qp)| {
            let Cell { mb, info, .. } = wait_for(cell);
            if mb.has_quantiser() {
                last_qp = qp;
            }
            MbInfo { qp: last_qp, ..*info }
        });
        (picture, infos.collect())
    }
}

impl Slice<'_> {
    const fn size(&self) -> (usize, usize) {
        (self.source.mb_width, self.source.mb_height)
    }

    /// How the picture next in time moved at a macroblock and around it.
    fn movements(&self, mbx: usize, mby: usize) -> [Option<Movement>; 5] {
        let [before, behind] = self.lists;
        let movements = behind
            .first()
            .or_else(|| before.first())
            .map_or(&[][..], |nearest| &nearest.movements);
        let (width, height) = self.size();
        [(0, 0), (-1, 0), (1, 0), (0, -1), (0, 1)].map(|(dx, dy)| {
            let (x, y) = (mbx.checked_add_signed(dx)?, mby.checked_add_signed(dy)?);
            if x >= width || y >= height {
                return None;
            }
            movements.get(y * width + x).copied().flatten()
        })
    }

    fn borders(planes: &Planes, stride: usize, mbx: usize, above: [Option<&Cell>; 3]) -> Borders {
        let [top_left, top, top_right] = above;
        fn left<const N: usize>(plane: &[u8], stride: usize, mbx: usize) -> Option<[u8; N]> {
            let at = (mbx * N).checked_sub(1)?;
            Some(std::array::from_fn(|y| plane[y * stride + at]))
        }
        Borders {
            luma: Border {
                top: top.map(|cell| cell.luma),
                left: left(&planes[LUMA], stride, mbx),
                corner: top_left.map_or(0, |cell| cell.luma[MB - 1]),
            },
            top_right: top_right.and_then(|cell| cell.luma.first_chunk().copied()),
            chroma: [0, 1].map(|plane| Border {
                top: top.map(|cell| cell.chroma[plane]),
                left: left(&planes[plane + 1], stride / 2, mbx),
                corner: top_left.map_or(0, |cell| cell.chroma[plane][CHROMA_MB - 1]),
            }),
        }
    }

    fn decide_row(&self, rows: &Rows, mby: usize) {
        let _guard = RowGuard { rows, row: mby };
        let Rows {
            width, cells, starts, ..
        } = rows;
        let width = *width;
        let stride = width * MB;
        let mut contexts = mby
            .checked_sub(1)
            .map_or(&self.contexts, |above| wait_for(&starts[above]))
            .clone();
        let mut planes = [LUMA, 1, 2].map(|plane| {
            let side = Picture::size(plane);
            vec![0; width * side * side]
        });
        for mbx in 0..width {
            // waiting for the farthest one is waiting for all
            if mby > 0 {
                wait_for(&cells[(mby - 1) * width + (mbx + 1).min(width - 1)]);
            }
            let cell = |x: usize, y: usize| cells[y * width + x].get()?.as_ref();
            let around = Around::of(mbx, mby, width, |x, y| cell(x, y).map(|cell| &cell.info));
            let above = [-1, 0, 1].map(|dx| {
                let (x, y) = (mbx.checked_add_signed(dx)?, mby.checked_sub(1)?);
                (x < width).then(|| cell(x, y))?
            });
            let setting = Setting {
                around,
                references: self.lists.map(<[_]>::len),
            };
            let at = mby * width + mbx;
            let choice = decide(Input {
                setting,
                mbx,
                mby,
                source: Samples::of(self.source, mbx, mby),
                number: self.number,
                lists: self.lists,
                resting: self.lists[1].first().map_or([false; 4], |next| next.resting(at)),
                border: Self::borders(&planes, stride, mbx, above),
                movements: self.movements(mbx, mby),
                contexts: &contexts,
                qp: self.qps[at],
                large_transform: self.cabac,
                habits: self.habits,
                effort: self.effort,
            });
            let info = write_macroblock(&mut contexts, &setting, &choice.mb, (0, false));
            let samples = choice.samples;
            store(&mut planes[LUMA], stride, mbx * MB, &samples.luma, MB);
            for (plane, samples) in samples.chroma.iter().enumerate() {
                store(&mut planes[plane + 1], stride / 2, mbx * CHROMA_MB, samples, CHROMA_MB);
            }
            let cell = Cell {
                mb: choice.mb,
                info,
                luma: *samples.luma.last_chunk().unwrap_or(&[0; MB]),
                chroma: samples
                    .chroma
                    .map(|plane| *plane.last_chunk().unwrap_or(&[0; CHROMA_MB])),
            };
            cells[at].get_or_init(|| Some(cell));
            if mbx + 1 == HEAD_START.min(width) {
                starts[mby].get_or_init(|| Some(contexts.clone()));
            }
        }
        rows.samples[mby].get_or_init(|| Some(planes));
    }

    /// Decides rows until all are taken. They are handed out in order, so the one that a row waits for is always under way.
    pub(super) fn work(&self, rows: &Rows) {
        loop {
            let row = rows.next.fetch_add(1, Ordering::Relaxed);
            if row >= rows.height {
                break;
            }
            self.decide_row(rows, row);
        }
    }

    /// The data of the slice, once all rows are decided.
    pub(super) fn write(&self, rows: &Rows) -> BitWriter {
        let (width, count) = (rows.width, rows.cells.len());
        let mut infos: Vec<MbInfo> = Vec::with_capacity(count);
        let mut cabac = Cabac::new(self.contexts.clone());
        let mut bits = BitWriter::default();
        let mut skips = 0;
        let (mut last_qp, mut changed) = (self.qp, false);
        for (index, cell) in rows.cells.iter().enumerate() {
            let mb = &wait_for(cell).mb;
            let setting = Setting {
                around: Around::of(index % width, index / width, width, |x, y| infos.get(y * width + x)),
                references: self.lists.map(<[_]>::len),
            };
            let delta = self.qps[index] - last_qp;
            infos.push(if self.cabac {
                let info = write_macroblock(&mut cabac, &setting, mb, (delta, changed));
                cabac.terminate(index + 1 == count);
                info
            } else {
                cavlc_syntax::write_macroblock(&mut bits, &mut skips, &setting, mb, delta)
            });
            changed = mb.has_quantiser() && delta != 0;
            if mb.has_quantiser() {
                last_qp = self.qps[index];
            }
        }
        if skips > 0 {
            bits.ue(skips);
        }
        if self.cabac { cabac.bits } else { bits }
    }
}

fn store(plane: &mut [u8], stride: usize, at: usize, samples: &[u8], side: usize) {
    for (row, samples) in plane[at..].chunks_mut(stride).zip(samples.chunks_exact(side)) {
        row[..side].copy_from_slice(samples);
    }
}
