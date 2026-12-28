//! Coding of one picture whose type and references are settled.

use std::sync::Arc;

use crate::encoders::hevc::engine::{
    Config, Packet,
    bitwriter::{BitWriter, nal_unit},
    cabac::Cabac,
    deblock,
    frame::{CTB_LOG2, ColField, Frame, SliceRefs, ZONE_LOG2, lambda_for},
    headers::{self, Rps, SliceInfo, SliceKind, StreamParams},
    pixel::Pixel,
    reference::RefPlane,
    sao, syntax,
    wave::Wave,
};

const ALIGN: usize = 8;

pub type Planes<S> = [Vec<S>; 3];

/// Width and height that coding blocks fill.
pub const fn padded_size(cfg: &Config) -> (usize, usize) {
    (cfg.width.next_multiple_of(ALIGN), cfg.height.next_multiple_of(ALIGN))
}

/// The parameter sets of all pictures, as Annex B.
pub fn parameter_sets<S: Pixel>(cfg: &Config) -> Vec<u8> {
    let (width, height) = padded_size(cfg);
    let mut data = Vec::new();
    headers::parameter_sets(
        &StreamParams {
            width,
            height,
            crop_right: width - cfg.width,
            crop_bottom: height - cfg.height,
            deblock: cfg.deblock,
            sao: cfg.sao,
            b_frames: cfg.b_frames,
            look: cfg.look,
            numbers: cfg.numbers,
            depth: S::DEPTH,
        },
        &mut data,
    );
    data
}

/// A picture that others refer to.
pub struct Anchor<S> {
    pub display: usize,
    planes: [RefPlane<S>; 3],
    field: ColField,
}

/// What is settled about a picture before it is coded.
pub struct Order<S> {
    pub kind: SliceKind,
    pub display: usize,
    pub qp: i32,
    /// Of the zones.
    pub zone_qps: Vec<i32>,
    /// Picture order counts of the picture and of its references.
    pub poc: i32,
    pub ref_poc: [i32; 2],
    pub rps: Rps,
    /// Whether later pictures may refer to it.
    pub is_reference: bool,
    pub source: Arc<Planes<S>>,
}

/// A picture in the works, shared by the threads that decide its trees.
pub struct Picture<'a, S> {
    cfg: &'a Config,
    order: &'a Order<S>,
    refs: [Option<Arc<Anchor<S>>>; 2],
    pub wave: Wave<S>,
    header: Vec<u8>,
}

/// The samples and decisions of a picture that only has to be written.
pub struct Decided<'a, S> {
    frame: Frame<'a, S>,
    offsets: Vec<sao::CtbSao>,
}

const fn init_type(kind: SliceKind) -> usize {
    match kind {
        SliceKind::Idr => 0,
        SliceKind::P => 1,
        SliceKind::B => 2,
    }
}

impl<'a, S: Pixel> Picture<'a, S> {
    pub fn new(cfg: &'a Config, order: &'a Order<S>, refs: [Option<Arc<Anchor<S>>>; 2]) -> Self {
        let mut bw = BitWriter::new();
        headers::slice_header(
            &mut bw,
            &SliceInfo {
                set: cfg.numbers.picture,
                kind: order.kind,
                qp: order.qp,
                poc: order.poc as u32,
                rps: &order.rps,
                sao: cfg.sao,
                col_from_l0: refs[1].is_none(),
            },
        );
        let header = bw.into_bytes();
        let first = Cabac::new(Vec::new(), order.qp, init_type(order.kind)).estimate();
        let (width, height) = padded_size(cfg);
        Self {
            cfg,
            order,
            refs,
            wave: Wave::new(width, height, first),
            header,
        }
    }

    /// The picture for the work of one thread.
    pub fn frame(&self) -> Frame<'_, S> {
        let (width, height) = padded_size(self.cfg);
        let [first, second] = self.refs.each_ref().map(Option::as_deref);
        let slice = SliceRefs {
            lists: [first, second].map(|anchor| anchor.map(|anchor| &anchor.planes)),
            col: second.or(first).map(|anchor| &anchor.field),
            col_from_l0: second.is_none(),
            ref_poc: self.order.ref_poc,
            poc: self.order.poc,
        };
        Frame::new(
            width,
            height,
            &self.order.zone_qps,
            &self.order.source,
            slice,
            self.cfg.effort,
        )
    }

    /// Applies the loop filters to a picture whose trees are all decided.
    pub fn filter<'f>(&'f self, mut frame: Frame<'f, S>) -> Decided<'f, S> {
        self.settle_quantizers(&mut frame);
        if self.cfg.deblock {
            deblock::deblock(&mut frame);
        }
        let mut offsets = Vec::new();
        if self.cfg.sao {
            let deblocked = frame.rec.clone();
            offsets = sao::choose(frame.src, &deblocked, frame.width, frame.height, |col, row| {
                lambda_for(frame.qp_of(col << CTB_LOG2, row << CTB_LOG2, CTB_LOG2)) * S::ERROR_SCALE
            });
            sao::apply_picture(&mut frame.rec, &deblocked, &offsets, frame.width, frame.height);
        }
        Decided { frame, offsets }
    }

    /// Tells all blocks the quantiser that a decoder takes them for, clause 8.6.1: up to the first levels of a zone the one that is expected from
    /// the blocks before.
    fn settle_quantizers(&self, frame: &mut Frame<S>) {
        const IN_TREE: usize = (1 << CTB_LOG2) - 1;
        const IN_ZONE: usize = (1 << ZONE_LOG2) - 1;
        let mut last = self.order.qp;
        for (_, units) in self.wave.trees() {
            let mut zone = None;
            for unit in units {
                let (x, y) = (unit.x & !IN_ZONE, unit.y & !IN_ZONE);
                if zone != Some((x, y)) {
                    zone = Some((x, y));
                    let left = if x & IN_TREE > 0 {
                        i32::from(frame.cell(x - 1, y).qp)
                    } else {
                        last
                    };
                    let above = if y & IN_TREE > 0 {
                        i32::from(frame.cell(x, y - 1).qp)
                    } else {
                        last
                    };
                    let expected = (left + above + 1) >> 1;
                    let wanted = frame.qp_of(x, y, unit.log2.max(ZONE_LOG2));
                    let index = frame.zone(x, y);
                    frame.zone_changes[index] = wanted - expected;
                    last = expected;
                }
                if unit.has_levels() {
                    last = frame.qp_of(x, y, unit.log2.max(ZONE_LOG2));
                }
                frame.set_cells(unit.x, unit.y, 1 << unit.log2, |cell| cell.qp = last as i8);
            }
        }
    }

    /// What later pictures need of this one.
    pub fn anchor(&self, Decided { frame, .. }: &Decided<'_, S>) -> Anchor<S> {
        let [luma, u, v] = &frame.rec;
        Anchor {
            display: self.order.display,
            planes: [
                RefPlane::luma(luma, frame.width),
                RefPlane::new(u, frame.width / 2),
                RefPlane::new(v, frame.width / 2),
            ],
            field: frame.motion_field(),
        }
    }

    pub fn write(&self, decided: &Decided<'_, S>) -> Packet {
        let Decided { frame, offsets } = decided;
        let Order { kind, qp, .. } = *self.order;
        let mut cabac = Cabac::new(self.header.clone(), qp, init_type(kind));
        let mut trees = self.wave.trees().zip(0..).peekable();
        while let Some((((col, row), units), index)) = trees.next() {
            if let Some(offsets) = offsets.get(index) {
                syntax::write_sao(&mut cabac, offsets, S::MAX_OFFSET, col, row);
            }
            syntax::write_ctu(&mut cabac, frame, col << CTB_LOG2, row << CTB_LOG2, units);
            cabac.terminate(trees.peek().is_none());
        }
        let nal = match kind {
            SliceKind::Idr => headers::NAL_IDR_N_LP,
            SliceKind::B if !self.order.is_reference => headers::NAL_TRAIL_N,
            SliceKind::P | SliceKind::B => headers::NAL_TRAIL_R,
        };
        let mut data = Vec::new();
        nal_unit(nal, &cabac.finish(), &mut data);
        Packet {
            data,
            display_index: self.order.display,
            #[cfg(test)]
            reconstruction: self.crop(&frame.rec),
            squared_error: squared_error(frame) / S::ERROR_SCALE,
        }
    }

    /// The picture as a decoder shows it, deep samples with their lower byte first.
    #[cfg(test)]
    fn crop(&self, rec: &Planes<S>) -> Vec<u8> {
        let (pw, _) = padded_size(self.cfg);
        let Config { width, height, .. } = *self.cfg;
        let mut out = Vec::with_capacity(width * height * 3 / 2);
        for (plane, data) in rec.iter().enumerate() {
            let (w, h, stride) = if plane == 0 {
                (width, height, pw)
            } else {
                (width / 2, height / 2, pw / 2)
            };
            for row in 0..h {
                S::append_bytes(&data[row * stride..row * stride + w], &mut out);
            }
        }
        out
    }
}

fn squared_error<S: Pixel>(frame: &Frame<'_, S>) -> f64 {
    /// The errors of so many samples can be added in 32 bits.
    const AT_ONCE: usize = 4096;
    let of_plane = |plane: usize| {
        let rows = frame.src[plane].chunks(AT_ONCE).zip(frame.rec[plane].chunks(AT_ONCE));
        rows.map(|(source, found)| f64::from(S::squared_error_of_rows(source, found)))
            .sum::<f64>()
    };
    (0..3).map(of_plane).sum()
}
