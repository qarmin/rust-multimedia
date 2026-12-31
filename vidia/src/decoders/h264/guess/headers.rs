//! Finding out how the headers of slices are written: with wrong lengths of their fields hardly any of the first pictures makes sense.

use std::{collections::HashSet, sync::Arc};

use super::{
    settings::{Format, HeaderFields, MAX_REFERENCE_FRAMES, Order, QP_BASE, Settings, Weights, YUV_420},
    units::Picture,
};
use crate::decoders::{
    common::{
        error::Result,
        guessing::{kept, passing},
        limits::Cancel,
    },
    h264::{
        bits::{Fields, unescape},
        parameters::{
            picture_set::{BidirectionalWeights, PictureSet},
            sequence::{ExpectedOrder, OrderCount, Sequence},
        },
        references::{Finished, Numbers, References},
        slice_header::{ListChange, Parity, SliceHeader, SliceKind},
    },
};

/// Longer than any header without weights of many references.
const HEAD_BYTES: usize = 256;
/// Of the headers read, one in this many may make no sense: a picture may be damaged or lost.
const ALLOWED_MISSES: usize = 8;

/// The beginning of a slice.
pub(super) struct Head {
    unit_header: u8,
    payload: Vec<u8>,
    set: u32,
}

/// What the header of a slice says when it is read in some way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Reading {
    /// Bit where the macroblocks begin.
    pub(super) position: usize,
    pub(super) uses_cabac: bool,
    /// Difference of the quantiser of the slice to that of the parameter set.
    pub(super) quantiser_delta: i32,
    pub(super) field: Option<Parity>,
    pub(super) frames_only: bool,
}

impl Head {
    pub(super) fn new(picture: &Picture<'_>) -> Option<Self> {
        let (&unit_header, payload) = picture.slices.first()?.split_first()?;
        Some(Self {
            unit_header,
            payload: unescape(payload.get(..HEAD_BYTES).unwrap_or(payload)).into_owned(),
            set: picture.set,
        })
    }

    fn parse(&self, set: &Arc<PictureSet>) -> Option<(SliceHeader, usize)> {
        let mut fields = Fields::new(&self.payload);
        let header = SliceHeader::parse(&mut fields, self.unit_header, |id| {
            debug_assert_eq!(id, self.set, "the set was read before");
            Ok(Arc::clone(set))
        });
        header.ok().map(|header| (header, fields.bits.position()))
    }

    pub(super) fn reading(&self, sets: &HeaderSets, choice: &HeaderFields) -> Option<Reading> {
        let (header, position) = self.parse(&sets.of(choice))?;
        Some(Reading {
            position,
            uses_cabac: choice.uses_cabac,
            quantiser_delta: header.quantiser - QP_BASE,
            field: header.field,
            frames_only: choice.frames_only,
        })
    }

    /// Whether the slice is predicted, and in which directions.
    pub(super) fn kind(&self) -> Option<SliceKind> {
        const KINDS: u32 = 5;
        let mut fields = Fields::new(&self.payload);
        let _first_macroblock = fields.unsigned().ok()?;
        match fields.unsigned().ok()? % KINDS {
            0 => Some(SliceKind::P),
            1 => Some(SliceKind::B),
            _ => Some(SliceKind::I),
        }
    }

    /// Whether the header leaves the lengths of the lists to the parameter set.
    pub(super) fn has_usual_lengths(&self, sets: &HeaderSets, choice: &HeaderFields) -> bool {
        let lengths = |references: [u32; 2]| {
            let choice = HeaderFields { references, ..*choice };
            let (header, _) = self.parse(&sets.of(&choice))?;
            Some(header.references)
        };
        let short = lengths([1; 2]);
        // with weights a header cannot be read at all with wrong lengths
        short.is_none() || short != lengths([2; 2])
    }

    /// The bits in front of arithmetically coded data fill up a byte with ones, in a few old encoders with zeros.
    fn filler(&self, position: usize) -> Option<bool> {
        let bits = position..position.next_multiple_of(8);
        let mut filler = bits.map(|bit| {
            self.payload
                .get(bit / 8)
                .is_some_and(|byte| byte >> (7 - bit % 8) & 1 != 0)
        });
        let first = filler.next().unwrap_or(true);
        filler.all(|bit| bit == first).then_some(first)
    }
}

/// Makes parameter sets for reading headers, from ones that are parsed only once.
pub(super) struct HeaderSets {
    sequence: Sequence,
    picture: PictureSet,
}

impl HeaderSets {
    pub(super) fn new() -> Option<Self> {
        let usual = Settings::for_headers(HeaderFields::USUAL);
        let [sequence, picture] = usual.sets(&[0]).try_into().ok()?;
        let sequence = Sequence::parse(&unescape(sequence.get(1..)?)).ok()?;
        let picture = PictureSet::parse(&unescape(picture.get(1..)?), &Arc::new(sequence.clone())).ok()?;
        Some(Self { sequence, picture })
    }

    fn of(&self, choice: &HeaderFields) -> Arc<PictureSet> {
        let sequence = Sequence {
            frame_num_bits: choice.frame_num_bits,
            frames_only: choice.frames_only,
            order: match choice.order {
                Order::Coded(bits) => OrderCount::Coded { bits },
                Order::Expected => OrderCount::Expected(ExpectedOrder {
                    has_deltas: true,
                    non_reference: 0,
                    bottom: 0,
                    cycle: Vec::new(),
                }),
                Order::Decoding => OrderCount::Decoding,
            },
            ..self.sequence.clone()
        };
        Arc::new(PictureSet {
            sequence: Arc::new(sequence),
            uses_cabac: choice.uses_cabac,
            has_bottom_order: choice.has_bottom_order,
            references: choice.references,
            weights_predicted: choice.weights.predicted,
            bidirectional_weights: if choice.weights.bidirectional {
                BidirectionalWeights::Explicit
            } else {
                BidirectionalWeights::Equal
            },
            controls_filter: choice.controls_filter,
            ..self.picture.clone()
        })
    }
}

impl HeaderFields {
    const USUAL: Self = Self {
        frame_num_bits: 4,
        frames_only: true,
        order: Order::Decoding,
        has_bottom_order: false,
        uses_cabac: true,
        weights: Weights {
            predicted: false,
            bidirectional: false,
        },
        references: [1, 1],
        controls_filter: true,
    };
}

impl Settings {
    pub(super) const fn for_headers(header: HeaderFields) -> Self {
        Self {
            header,
            format: Format {
                chroma: YUV_420,
                depth: 8,
            },
            columns: 1,
            rows: 2,
            adaptive_fields: false,
            transform_8x8: false,
            direct_8x8: true,
            constrained_intra: false,
            implicit_weights: false,
            quantiser: QP_BASE,
            chroma_offset: 0,
            reference_frames: 1,
            reordered_frames: 0,
            allows_gaps: false,
            padding: None,
        }
    }
}

/// All ways in which headers may be written. Lengths of the lists only matter for them when there are weights.
fn choices(has_b: bool) -> Vec<HeaderFields> {
    const BITS: std::ops::RangeInclusive<u32> = 4..=16;
    const WEIGHTED_LENGTHS: std::ops::RangeInclusive<u32> = 1..=MAX_REFERENCE_FRAMES;
    const BACKWARD_LENGTHS: [u32; 2] = [1, 2];
    const FLAGS: [bool; 2] = [false, true];
    let none = Weights {
        predicted: false,
        bidirectional: false,
    };
    let mut weights = vec![(none, [1, 1])];
    for references in WEIGHTED_LENGTHS.flat_map(|forward| BACKWARD_LENGTHS.map(|backward| [forward, backward])) {
        if references[1] == 1 {
            weights.push((
                Weights {
                    predicted: true,
                    ..none
                },
                references,
            ));
        }
        for predicted in FLAGS.into_iter().filter(|_| has_b) {
            let of_both = Weights {
                predicted,
                bidirectional: true,
            };
            weights.push((of_both, references));
        }
    }
    let orders = [Order::Decoding, Order::Expected];
    let orders: Vec<_> = orders.into_iter().chain(BITS.map(Order::Coded)).collect();
    let mut found = Vec::new();
    for frame_num_bits in BITS {
        for &order in &orders {
            for flags in 0..1_u32 << 4 {
                let flag = |bit: u32| flags >> bit & 1 != 0;
                if flag(1) && order == Order::Decoding {
                    continue;
                }
                found.extend(weights.iter().map(|&(weights, references)| HeaderFields {
                    frame_num_bits,
                    frames_only: !flag(0),
                    order,
                    has_bottom_order: flag(1),
                    uses_cabac: !flag(2),
                    controls_filter: !flag(3),
                    weights,
                    references,
                }));
            }
        }
    }
    found
}

/// What the headers so far lead to expect of the next one.
#[derive(Default)]
struct Expectation {
    /// Number of the next picture.
    frame_num: Option<u32>,
    last: Option<(u32, Option<Parity>)>,
    /// Orders since the last clean start.
    orders: Vec<u32>,
    quantisers: [Option<i32>; 3],
}

impl Expectation {
    /// How strange a header is, `None` when it cannot follow those before it.
    fn cost(&mut self, header: &SliceHeader, order: Order) -> Option<u32> {
        const FARTHEST: u32 = 128;
        const STRANGE: u32 = 8;
        let is_restart = header.restart.is_some();
        let is_second_field = self.last.is_some_and(|(number, field)| {
            number == header.frame_num && field.map(Parity::opposite) == header.field && header.field.is_some()
        });
        let is_expected =
            is_restart || is_second_field || self.frame_num.is_none_or(|number| number == header.frame_num);
        let modulus = 1 << header.sequence().frame_num_bits;
        self.frame_num = Some((header.frame_num + u32::from(header.is_reference)) % modulus);
        self.last = Some((header.frame_num, header.field));
        if is_restart {
            self.orders.clear();
        }
        let mut cost = 0;
        if let Order::Coded(bits) = order {
            let modulus = 1_u32 << bits;
            let lsb = header.order.lsb;
            let distance = |other: u32| {
                let ahead = (lsb + modulus - other) % modulus;
                ahead.min(modulus - ahead)
            };
            let is_repeated = header.field.is_none() && self.orders.iter().rev().take(4).any(|&other| other == lsb);
            let is_far = self.orders.last().is_some_and(|&last| distance(last) > FARTHEST);
            let is_late_start = is_restart && !is_second_field && lsb != 0;
            cost += STRANGE * (u32::from(is_repeated) + u32::from(is_far) + u32::from(is_late_start));
            // frames mostly count by two
            cost += u32::from(!lsb.is_multiple_of(2) && header.field.is_none());
            self.orders.push(lsb);
        }
        cost += header.order.bottom_delta.unsigned_abs().saturating_sub(1).min(STRANGE);
        cost += header.order.deltas[0].unsigned_abs().min(STRANGE);
        let kind = match header.kind {
            SliceKind::P | SliceKind::SwitchingP => 0,
            SliceKind::B => 1,
            SliceKind::I | SliceKind::SwitchingI => 2,
        };
        let quantiser = &mut self.quantisers[kind];
        cost += quantiser
            .map_or(0, |last| (last - header.quantiser).unsigned_abs() / 2)
            .min(STRANGE);
        *quantiser = Some(header.quantiser);
        cost += u32::from(header.changes.iter().any(|changes| !changes.is_empty()));
        cost += (header.filter.alpha_offset.unsigned_abs() + header.filter.beta_offset.unsigned_abs()) / 4;
        is_expected.then_some(cost)
    }
}

/// How strange the headers are when they are read like this, `None` when too many of them make no sense.
fn rate(sets: &HeaderSets, choice: &HeaderFields, heads: &[Head]) -> Option<u32> {
    const MISS: u32 = 64;
    let set = sets.of(choice);
    let mut expectation = Expectation::default();
    let (mut misses, mut cost) = (0, 0);
    for head in heads {
        let of_head = head.parse(&set).and_then(|(header, position)| {
            let of_filler = if choice.uses_cabac {
                const OF_ZEROS: u32 = 4;
                if head.filler(position)? { 0 } else { OF_ZEROS }
            } else {
                0
            };
            Some(of_filler + expectation.cost(&header, choice.order)?)
        });
        if let Some(of_head) = of_head {
            cost += of_head;
        } else {
            misses += 1;
            if misses > heads.len() / ALLOWED_MISSES {
                return None;
            }
        }
    }
    Some(cost + MISS * misses as u32)
}

/// The ways in which the headers of the first pictures make sense, the likely ones first. Hardly any data but H.264 has one.
pub(super) fn fitting(sets: &HeaderSets, heads: &[Head], threads: usize, cancel: &Cancel) -> Result<Vec<HeaderFields>> {
    let has_b = heads.iter().any(|head| head.kind() == Some(SliceKind::B));
    let choices = choices(has_b);
    // the first ones already rule most of them out
    const FEW: usize = 8;
    let few = heads.get(..FEW).unwrap_or(heads);
    let choices = passing(&choices, threads, cancel, |choice| rate(sets, choice, few).is_some())?;
    let mut rated = kept(&choices, threads, cancel, |choice| rate(sets, choice, heads))?;
    rated.sort_by_key(|&(_, cost)| cost);
    Ok(rated.into_iter().map(|(choice, _)| choice).collect())
}

/// Frames in the lists of a picture. One may be in a list more than once, with other weights.
fn different_frames(header: &SliceHeader, settings: &Settings) -> [u32; 2] {
    if header.field.is_some() {
        return [0; 2];
    }
    let cycle = 1_i64 << settings.header.frame_num_bits;
    let of_list = |count: u32, changes: &[ListChange]| {
        let mut number = i64::from(header.frame_num);
        let mut named = HashSet::new();
        let repeated = changes.iter().filter(|change| match change {
            ListChange::Short(difference) => {
                number = (number + i64::from(*difference)).rem_euclid(cycle);
                !named.insert((true, number))
            }
            ListChange::Long(index) => !named.insert((false, i64::from(*index))),
        });
        count.saturating_sub(repeated.count() as u32)
    };
    let [forward, backward] = &header.changes;
    [
        of_list(header.references[0], forward),
        of_list(header.references[1], backward),
    ]
}

/// The fewest frames to keep with which the pictures that headers name as no longer needed are there.
pub(super) fn least_references(settings: &Settings, sets: &HeaderSets, heads: &[Head]) -> u32 {
    let set = sets.of(&settings.header);
    let headers: Vec<_> = heads
        .iter()
        .filter_map(|head| head.parse(&set))
        .map(|(header, _)| header)
        .collect();
    let contradictions = |capacity: u32| {
        let mut references = References::default();
        references.set_capacity(capacity);
        let mut last: Option<&SliceHeader> = None;
        for header in headers.iter().filter(|header| header.is_reference) {
            let is_second_field = last.is_some_and(|last| {
                last.frame_num == header.frame_num
                    && last.field.is_some()
                    && last.field.map(Parity::opposite) == header.field
            });
            let finished = Finished {
                numbers: Numbers {
                    current: header.frame_num,
                    cycle: 1 << settings.header.frame_num_bits,
                },
                field: header.field,
                orders: [0; 2],
                is_second_field,
                is_absent: false,
            };
            references.finish((), &finished, &header.markings);
            last = (!is_second_field).then_some(header);
        }
        references.contradictions()
    };
    // pictures predicted from two sides need one on each
    let sides = if heads.iter().any(|head| head.kind() == Some(SliceKind::B)) {
        2
    } else {
        1
    };
    let of_headers = headers.iter().flat_map(|header| different_frames(header, settings));
    let named = (settings.header.references.into_iter().chain(of_headers).max())
        .unwrap_or(1)
        .clamp(sides, MAX_REFERENCE_FRAMES);
    let least = (1..=MAX_REFERENCE_FRAMES).min_by_key(|&capacity| contradictions(capacity));
    least.map_or(named, |least| least.max(named))
}

/// Adds how many pictures are decoded before others that are shown earlier.
pub(super) fn with_reordering(settings: Settings, sets: &HeaderSets, heads: &[Head]) -> Settings {
    let Order::Coded(bits) = settings.header.order else {
        return settings;
    };
    let set = sets.of(&settings.header);
    let modulus = 1_i64 << bits;
    let cycle = 1_u32 << settings.header.frame_num_bits;
    let (mut orders, mut most, mut next) = (Vec::new(), 0, None);
    for (header, _) in heads.iter().filter_map(|head| head.parse(&set)) {
        if header.field == Some(Parity::Bottom) {
            continue;
        }
        // where pictures are missing the orders do not say how far it is
        if header.restart.is_some() || next.is_some_and(|next| next != header.frame_num) {
            orders.clear();
        }
        next = Some((header.frame_num + u32::from(header.is_reference)) % cycle);
        let lsb = i64::from(header.order.lsb);
        let last = orders.last().copied().unwrap_or(lsb);
        // the one next to the last order that ends with these bits
        let order = lsb + (last - lsb + modulus / 2).div_euclid(modulus) * modulus;
        most = most.max(orders.iter().filter(|&&other| other > order).count());
        orders.push(order);
    }
    Settings {
        reordered_frames: (most as u32).min(MAX_REFERENCE_FRAMES),
        ..settings
    }
}
