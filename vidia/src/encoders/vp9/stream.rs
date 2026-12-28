//! The frames that decoders keep, and the coding of the next one from them.

use std::{borrow::Cow, sync::Arc};

use crate::encoders::{
    common::{
        BT601, CodedPicture, Coding, EncoderConfig, Frame, Layer, PictureCoder,
        bool_coder::BoolEncoder,
        steady::{Neighbour, steadied},
    },
    vp9::{
        effort::Effort,
        frame::{self, FrameInput, Unit},
        header::{self, FrameHeader},
        loop_filter,
        picture::{Picture, Plane, Reference},
        pixel::Pixel,
        probabilities::{Probabilities, adapted},
        symbols::Counts,
        types::RefKind,
    },
};

const KEY_QP_DROP: f64 = 6.0;
/// Added to the quantiser of the scale of H.264.
const ROW_OFFSET: f64 = 0.2;
const ROW_END_OFFSET: f64 = -1.5;
const ANCHOR_OFFSET: f64 = -1.0;
const INNER_OFFSETS: [f64; 2] = [1.2, 2.2];
const LEAF_OFFSET: f64 = 3.2;
const FILTER_LEVEL_DIVISOR: u8 = 7;
/// The step of the quantiser of H.264 in the units of the coefficients of VP9.
const STEP_SCALE: f64 = 8.0;
/// Squared error that a bit is worth between ways to code a group, in squares of the step.
const BIT_WORTH: f64 = 0.005;

const SLOTS: usize = 8;
const EVERY_SLOT: u8 = u8::MAX;
/// Kept probabilities, and which of them are for frames that no other is predicted from and for the rest.
const CONTEXTS: usize = 4;
const OTHERS: u8 = 0;
const LEAVES: u8 = 1;

/// What a decoder shows, for tests.
#[cfg(test)]
pub type Recon = Vec<u8>;
#[cfg(not(test))]
pub type Recon = ();

struct Kept<S> {
    reference: Reference<S>,
    #[cfg(test)]
    recon: Recon,
}

/// How a frame is coded.
struct Role {
    is_key: bool,
    is_shown: bool,
    qp: f64,
    context: u8,
    /// The slots that it replaces, one bit each.
    refreshed: u8,
    /// By `RefKind`.
    slots: [Option<u8>; 3],
}

#[derive(Clone)]
pub struct Stream<S> {
    width: usize,
    height: usize,
    threads: usize,
    color_codes: [u8; 3],
    full_range: bool,
    slots: [Option<Arc<Kept<S>>>; SLOTS],
    probabilities: [Arc<Probabilities>; CONTEXTS],
    /// The strength of the loop filter in the last frame with each of the probabilities.
    filter_levels: [Option<u8>; CONTEXTS],
    /// The blocks of the last frame, if vectors may be predicted from them.
    previous: Option<Arc<Vec<Unit>>>,
    follows_key: bool,
    effort: Effort,
}

/// How strongly the edges of blocks are smoothed at first: more for coarser quantisers.
fn filter_level(quantizer_index: u8) -> u8 {
    (quantizer_index / FILTER_LEVEL_DIVISOR).min(loop_filter::MAX_LEVEL as u8)
}

/// The quantiser index whose step is the nearest to the one of an H.264 quantiser.
fn quantizer_index<S: Pixel>(qp: f64) -> u8 {
    let wanted = STEP_SCALE * 0.625 * (qp / 6.0).exp2() * f64::from(1 << S::MORE_BITS);
    (1..=u8::MAX)
        .min_by(|&a, &b| {
            let distance = |index: u8| (f64::from(S::STEPS[1][usize::from(index)]) - wanted).abs();
            distance(a).total_cmp(&distance(b))
        })
        .unwrap_or(1)
}

impl<S: Pixel> Stream<S> {
    pub fn new(config: &EncoderConfig) -> Self {
        Self {
            width: config.width as usize,
            height: config.height as usize,
            threads: config.threads.max(1),
            color_codes: BT601,
            full_range: false,
            slots: [const { None }; SLOTS],
            probabilities: std::array::from_fn(|_| Arc::default()),
            filter_levels: [None; CONTEXTS],
            previous: None,
            follows_key: false,
            effort: Effort::of(config.speed),
        }
    }

    pub const fn set_colors(&mut self, frame: &Frame<S>) {
        self.color_codes = frame.color_codes;
        self.full_range = frame.full_range;
    }

    pub const fn colors(&self) -> ([u8; 3], bool) {
        (self.color_codes, self.full_range)
    }

    #[cfg(test)]
    fn recon(&self, slot: u8) -> Recon {
        let kept = self.slots[usize::from(slot)].as_ref();
        kept.map(|kept| kept.recon.clone()).unwrap_or_default()
    }

    fn code_as(&mut self, source: &Picture<S>, role: &Role) -> CodedPicture<Recon> {
        let (width, height) = (self.width, self.height);
        let index = quantizer_index::<S>(role.qp);
        let context = usize::from(role.context);
        if role.is_key {
            self.probabilities = std::array::from_fn(|_| Arc::default());
        }
        let before = Arc::clone(&self.probabilities[context]);
        let kept = role
            .slots
            .map(|slot| slot.and_then(|slot| self.slots[usize::from(slot)].clone()));
        let output = frame::code(&FrameInput {
            source,
            references: kept.each_ref().map(|kept| kept.as_ref().map(|kept| &kept.reference)),
            previous: self
                .previous
                .as_ref()
                .filter(|_| !role.is_key)
                .map(|units| units.as_slice()),
            probabilities: &before,
            width,
            height,
            steps: S::STEPS.map(|table| i32::from(table[usize::from(index)])),
            tiles: &header::tiles(width),
            threads: self.threads,
            effort: self.effort,
        });
        let facts = frame::filter_facts(&output.units);
        let guess = self.filter_levels[context].unwrap_or_else(|| filter_level(index));
        let (level, reconstruction) =
            loop_filter::best_filtered(&facts, width.div_ceil(8), guess, &output.recon, source);
        self.filter_levels[context] = Some(level);
        let mut counts = Counts::default();
        for tile in &output.symbols {
            counts.add(&tile.counts);
        }
        let has_later = role.slots[RefKind::Later as usize].is_some();
        let mut used = (*before).clone();
        let compressed = header::write_compressed(&mut used, &counts, role.is_key, has_later);
        let mut tiles = Vec::new();
        for (index, tile) in output.symbols.iter().enumerate() {
            let mut bits = BoolEncoder::with_marker();
            tile.write(&mut bits, &used);
            let data = bits.finish();
            if index + 1 < output.symbols.len() {
                tiles.extend_from_slice(&(data.len() as u32).to_be_bytes());
            }
            tiles.extend_from_slice(&data);
        }
        self.probabilities[context] = Arc::new(adapted(&used, &before, &counts, role.is_key, self.follows_key));
        self.follows_key = role.is_key;
        self.previous = role.is_shown.then(|| Arc::new(output.units));
        let last = role.slots[0].unwrap_or(0);
        let mut data = header::write_uncompressed(&FrameHeader {
            key: role.is_key,
            is_deep: S::MORE_BITS > 0,
            is_shown: role.is_shown,
            width,
            height,
            quantizer_index: index,
            filter_level: level,
            color_codes: self.color_codes,
            full_range: self.full_range,
            compressed_size: compressed.len(),
            reference_slots: role.slots.map(|slot| slot.unwrap_or(last)),
            has_later,
            refreshed: role.refreshed,
            context: role.context,
        });
        data.extend_from_slice(&compressed);
        data.extend_from_slice(&tiles);
        if role.refreshed != 0 {
            let kept = Arc::new(Kept {
                reference: Reference::new(&reconstruction),
                #[cfg(test)]
                recon: reconstruction.cropped(),
            });
            let slots = self.slots.iter_mut().enumerate();
            for (_, slot) in slots.filter(|(index, _)| role.refreshed >> index & 1 != 0) {
                *slot = Some(Arc::clone(&kept));
            }
        }
        CodedPicture {
            data,
            error: reconstruction.squared_error(source) as f64,
            #[cfg(test)]
            recon: reconstruction.cropped(),
            #[cfg(not(test))]
            recon: (),
        }
    }
}

impl<S: Pixel> PictureCoder for Stream<S> {
    type Picture = Picture<S>;
    type Recon = Recon;

    fn luma(picture: &Picture<S>) -> (Cow<'_, [u8]>, usize) {
        let plane = &picture.planes[0];
        (S::bytes(&plane.samples), plane.stride)
    }

    fn code_key(&mut self, picture: &Picture<S>, _number: u32, qp: f64) -> CodedPicture<Recon> {
        self.code_as(
            picture,
            &Role {
                is_key: true,
                is_shown: true,
                qp: qp - KEY_QP_DROP,
                context: OTHERS,
                refreshed: EVERY_SLOT,
                slots: [None; 3],
            },
        )
    }

    fn code(&mut self, picture: &Picture<S>, coding: &Coding, _start: u32, qp: f64) -> CodedPicture<Recon> {
        let (offset, context) = match coding.layer {
            Layer::Row => (ROW_OFFSET, OTHERS),
            Layer::RowEnd => (ROW_END_OFFSET, OTHERS),
            Layer::Anchor => (ANCHOR_OFFSET, OTHERS),
            Layer::Inner(depth) => (INNER_OFFSETS[depth.min(1)], OTHERS),
            Layer::Leaf => (LEAF_OFFSET, LEAVES),
        };
        self.code_as(
            picture,
            &Role {
                is_key: false,
                is_shown: coding.is_shown,
                qp: qp + offset,
                context,
                refreshed: coding.keep.map_or(0, |slot| 1 << slot),
                slots: [Some(coding.before), coding.older, coding.after],
            },
        )
    }

    fn show(&self, slot: u8) -> CodedPicture<Recon> {
        CodedPicture {
            data: header::show(slot, S::MORE_BITS > 0),
            error: 0.0,
            #[cfg(test)]
            recon: self.recon(slot),
            #[cfg(not(test))]
            recon: (),
        }
    }

    fn steadied(
        picture: &Picture<S>,
        neighbours: &[(&Picture<S>, i32)],
        step: f32,
        threads: usize,
    ) -> Option<Picture<S>> {
        let neighbours: Vec<_> = neighbours
            .iter()
            .map(|&(neighbour, distance)| Neighbour {
                planes: neighbour.planes.each_ref().map(Plane::view),
                distance,
            })
            .collect();
        let step = step * (1 << S::MORE_BITS) as f32;
        let samples = steadied(picture.planes.each_ref().map(Plane::view), &neighbours, step, threads);
        let mut picture = picture.clone();
        for (plane, samples) in picture.planes.iter_mut().zip(samples) {
            plane.samples = samples;
        }
        Some(picture)
    }

    fn packet(&self, parts: Vec<Vec<u8>>, _is_key: bool) -> Vec<u8> {
        header::superframe(parts)
    }

    fn bit_worth(qp: f64) -> f64 {
        let step = f64::from(S::STEPS[1][usize::from(quantizer_index::<S>(qp))]);
        BIT_WORTH * step * step
    }
}
