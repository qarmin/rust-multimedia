//! H.264 encoder: Main profile with CABAC or Baseline with CAVLC, one slice per picture, Intra 4x4, Intra 16x16 and inter macroblocks of 16x16, 16x8, 8x16 and four 8x8 with quarter pixel motion. Where it pays off and the container allows it, pictures are coded in groups of four with B pictures. With such groups the quantiser of a macroblock follows how much the next pictures take from it (`ahead.rs`); the shared rate control moves all of them.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    reason = "blocks of fixed sizes are indexed by positions computed from the picture size, which the encoder checks, and never from the data of a file"
)]

mod ahead;
mod bits;
mod cabac;
mod cavlc;
mod cavlc_syntax;
mod deblock;
mod decide;
mod effort;
mod group;
mod headers;
mod intra;
mod levels;
mod motion;
mod motion_syntax;
mod picture;
mod plan;
mod rebuild;
mod reference;
mod search;
mod slice;
mod syntax;
mod tables;
mod tasks;
#[cfg(test)]
mod tests;
mod transform;
mod transform8;
mod weights;

use std::{
    collections::{HashMap, VecDeque},
    ops::Range,
    sync::Arc,
};

use ahead::{AHEAD, Ahead, Step};
use decide::{Habits, bit_worth};
use effort::Effort;
use group::{DELAY, LARGEST, Role};
use headers::ParameterSets;
pub use headers::{LAST_PICTURE_SET, LAST_SEQUENCE_SET, SetNumbers};
use picture::{MB, Picture};
use plan::{Reach, State};
use tasks::Tasks;

use crate::encoders::common::{
    Codec, EncodedPacket, EncoderConfig, Error, Frame, Habit, Look, MAX_QP as RATE_MAX_QP, RateControl, Result,
    VideoEncoder, check_frame,
    crew::{self, Coded},
    share,
};

/// Key pictures are coded finer, because everything after them is predicted from them.
const KEY_QP_DROP: i32 = 6;
/// Pictures between two others are coded coarser: the ones that others need, and the ones that nothing needs.
const MIDDLE_QP_RISE: i32 = 2;
const LEAF_QP_RISE: i32 = 4;
/// Macroblocks that nothing depends on are coded that much coarser, the others finer by their weight.
const UNUSED_QP_RISE: f32 = 4.0;
const QP_PER_DOUBLED_WEIGHT: f32 = 2.5;
const QP_PER_DOUBLED_ERROR: f32 = 3.0;
/// The squared error that suits a sample at the price of a bit, as a share of that price: 1 / (2 ln 2).
const ALLOWED_ERROR_SHARE: f32 = 0.721;
/// Weight of the bits when ways to code a group are compared, relative to that inside of a picture. Found by the sizes at equal quality.
const GROUP_BIT_WORTH: f64 = 2.2;
/// A key picture is about this many times as large as a predicted one.
const KEY_WEIGHT: f64 = 4.0;

/// A cut nearer to the last key picture gives none.
const NEAREST_KEYS: i64 = 12;

/// How often pictures are coded again that are too large for the bit rate.
const MOST_RETRIES: usize = 3;

/// Groups or key pictures that are coded at once when nothing has to be learned from one for the next, and those of large pictures, which
/// keep the threads busy alone and take a lot of memory.
const UNITS_AT_ONCE: usize = 4;
const LARGE_UNITS_AT_ONCE: usize = 2;
/// Macroblocks of a large picture, more than 1920x1088 has.
const LARGE: usize = 8161;

/// Pictures that are coded together: a key picture, a group, or one after the other.
struct Unit {
    /// Among those that wait.
    pictures: Range<usize>,
    grouped: bool,
}

/// A coded unit.
struct Done {
    packets: Vec<EncodedPacket>,
    /// Squared error and weighted bits.
    cost: f64,
    /// Behind the unit.
    state: State,
    #[cfg(test)]
    shown: Vec<Arc<Picture>>,
}

impl Done {
    fn sizes(&self) -> Vec<usize> {
        self.packets.iter().map(|packet| packet.data.len()).collect()
    }
}

/// A picture that is not coded yet.
struct Waiting {
    source: Arc<Picture>,
    /// Whether another scene begins with it, once that is known.
    cut: Option<bool>,
    key: bool,
}

pub struct H264Encoder {
    config: EncoderConfig,
    mb_width: usize,
    mb_height: usize,
    /// Quantiser of the pictures predicted from earlier ones only.
    base_qp: i32,
    rate: Option<RateControl>,
    state: State,
    waiting: VecDeque<Waiting>,
    ahead: Ahead,
    habit: Habit,
    /// Pictures given to the encoder, and those that are coded.
    count: i64,
    coded: i64,
    ready: VecDeque<EncodedPacket>,
    sets: ParameterSets,
    numbers: SetNumbers,
    /// Told by the first picture unless it is set.
    look: Option<Look>,
    habits: Habits,
    effort: Effort,
    /// Tests move the quantiser of every macroblock at random to check the syntax of its changes.
    #[cfg(test)]
    wobble: bool,
    #[cfg(test)]
    shown: VecDeque<Arc<Picture>>,
}

impl H264Encoder {
    pub fn new(config: EncoderConfig) -> Result<Self> {
        config.validate(Codec::H264)?;
        let mb_width = (config.width as usize).div_ceil(MB);
        let mb_height = (config.height as usize).div_ceil(MB);
        Ok(Self {
            config,
            mb_width,
            mb_height,
            base_qp: config.rate.quality().qp().round() as i32,
            rate: RateControl::of(&config, KEY_WEIGHT),
            state: State::default(),
            waiting: VecDeque::new(),
            ahead: Ahead::default(),
            habit: Habit::default(),
            count: 0,
            coded: 0,
            ready: VecDeque::new(),
            sets: ParameterSets::new(&config, mb_width, mb_height, Look::default(), SetNumbers::default()),
            numbers: SetNumbers::default(),
            look: None,
            habits: Habits::default(),
            effort: Effort::of(config.speed),
            #[cfg(test)]
            wobble: false,
            #[cfg(test)]
            shown: VecDeque::new(),
        })
    }

    /// Makes the stream one that can stand in a track together with another one.
    pub fn beside_other(mut self, numbers: SetNumbers, look: Look) -> Result<Self> {
        if numbers.sequence > LAST_SEQUENCE_SET || numbers.picture > LAST_PICTURE_SET {
            return Err(Error::Unsupported("such numbers of parameter sets".to_owned()));
        }
        self.numbers = numbers;
        self.look = Some(look);
        self.sets = ParameterSets::new(&self.config, self.mb_width, self.mb_height, look, numbers);
        Ok(self)
    }

    fn source_picture(&self, frame: &Frame) -> Picture {
        let mut picture = Picture::blank(self.mb_width, self.mb_height);
        for (index, samples) in frame.planes.iter().enumerate() {
            let (width, height) = if index == 0 {
                (frame.width as usize, frame.height as usize)
            } else {
                (frame.width.div_ceil(2) as usize, frame.height.div_ceil(2) as usize)
            };
            let stride = picture.stride(index);
            let target = &mut picture.planes[index];
            for (y, target) in target.chunks_exact_mut(stride).enumerate() {
                let row = &samples[y.min(height - 1) * width..][..width];
                let (inside, outside) = target.split_at_mut(width);
                inside.copy_from_slice(row);
                outside.fill(row[width - 1]);
            }
        }
        picture
    }

    /// The quantiser wanted for every macroblock of the picture at the position `number`.
    fn macroblock_qps(&self, number: i64, role: Role, weights: Option<&Vec<f32>>) -> Vec<i32> {
        let limit = |qp: i32| qp.clamp(0, RATE_MAX_QP as i32);
        #[cfg(test)]
        if self.wobble {
            let mut state = 12345_u32 + number as u32;
            return (0..self.mb_width * self.mb_height)
                .map(|_| {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    limit(self.base_qp + qp_offset(role) + (state >> 24) as i32 % 13 - 6)
                })
                .collect();
        }
        let _ = number;
        weights.map_or_else(
            || vec![limit(self.base_qp + qp_offset(role)); self.mb_width * self.mb_height],
            |weights| {
                let offset = |weight: &f32| UNUSED_QP_RISE - QP_PER_DOUBLED_WEIGHT * weight.log2();
                weights
                    .iter()
                    .map(|weight| limit(self.base_qp + offset(weight).round() as i32))
                    .collect()
            },
        )
    }

    fn update_quantiser(&mut self) {
        if let Some(rate) = &self.rate {
            self.base_qp = rate.qp().round().clamp(0.0, RATE_MAX_QP) as i32;
        }
    }

    /// Squared error that a bit is worth where nothing depends on a macroblock.
    fn unused_bit_worth(&self) -> f32 {
        bit_worth(self.base_qp) * (UNUSED_QP_RISE / QP_PER_DOUBLED_ERROR).exp2()
    }

    /// Pictures coded together from the one that waits at `first` on.
    fn unit(&self, first: usize) -> usize {
        if !self.config.reorders() || self.waiting[first].key {
            return 1;
        }
        let rest = self.waiting.range(first..).take(LARGEST);
        rest.take_while(|waiting| !waiting.key).count()
    }

    /// Finds out where scenes begin, for all pictures behind which another one is known or none will come.
    fn find_cuts(&mut self, all: bool) {
        let first = self.count - self.waiting.len() as i64;
        let known = self.waiting.len() - usize::from(!all).min(self.waiting.len());
        let open = (0..known).filter(|&place| self.waiting[place].cut.is_none());
        let cuts = share::map(open.collect(), self.config.threads, |place| {
            (place, self.ahead.is_cut(first + place as i64))
        });
        for (place, is_cut) in cuts {
            self.waiting[place].cut = Some(is_cut);
        }
    }

    /// Decides which of the pictures that wait are key pictures.
    fn plan_keys(&mut self) {
        let first = self.count - self.waiting.len() as i64;
        let mut last = self.state.last_key;
        for (number, waiting) in (first..).zip(&mut self.waiting) {
            let distance = number - last;
            waiting.key = number == 0
                || distance >= i64::from(self.config.keyframe_interval)
                || waiting.cut == Some(true) && distance >= NEAREST_KEYS;
            if waiting.key {
                last = number;
            }
        }
    }

    /// What the pictures that wait are predicted from when the first group is coded with pictures between others or without.
    fn steps(&self, grouped: bool) -> Vec<Step> {
        let first_number = self.count - self.waiting.len() as i64;
        let mut steps = Vec::with_capacity(self.waiting.len());
        let mut known: Vec<i64> = Vec::new();
        let mut first = 0;
        while first < self.waiting.len() {
            let size = self.unit(first);
            let key = self.waiting[first].key;
            if key {
                known.clear();
            }
            let grouped = if first == 0 { grouped } else { self.habit.is_grouped() };
            for (place, role) in group::order(size, key, grouped) {
                let number = first_number + (first + place) as i64;
                let before = known.iter().copied().filter(|&known| known < number).max();
                let behind = known.iter().copied().filter(|&known| known > number).min();
                steps.push(Step {
                    number,
                    references: [before, behind],
                });
                if role.is_reference() {
                    known.push(number);
                }
            }
            first += size;
        }
        steps
    }

    /// Codes units, each as if those in front of it were coded before. With `is_choice` they are ways to code the same pictures instead.
    fn code(&mut self, units: &[Unit], is_choice: bool) -> Vec<Done> {
        let allowed = ALLOWED_ERROR_SHARE * self.unused_bit_worth();
        let mut weights: Vec<HashMap<i64, Vec<f32>>> = Vec::new();
        if self.config.reorders() {
            for unit in &units[..if is_choice { units.len() } else { 1 }] {
                let steps = self.steps(unit.grouped);
                weights.push(self.ahead.weights(&steps, allowed, self.config.threads));
            }
        }
        let first_number = self.count - self.waiting.len() as i64;
        let reach = Reach {
            reorders: self.config.reorders(),
            references: self.effort.references,
        };
        let mut tasks = Vec::new();
        let mut state = self.state.clone();
        let mut places = Vec::with_capacity(units.len());
        for (index, unit) in units.iter().enumerate() {
            let (start, size) = (tasks.len(), unit.pictures.len());
            let weights = weights.get(if is_choice { index } else { 0 });
            if is_choice {
                state = self.state.clone();
            }
            for (place, role) in group::order(size, self.waiting[unit.pictures.start].key, unit.grouped) {
                let place = unit.pictures.start + place;
                let number = first_number + place as i64;
                let weights = weights.and_then(|weights| weights.get(&number));
                let qps = self.macroblock_qps(number, role, weights);
                let source = Arc::clone(&self.waiting[place].source);
                state.plan(&mut tasks, (number, role), source, (qps, weights.cloned()), reach);
            }
            places.push((start..tasks.len(), state.clone()));
        }
        let tasks = Tasks {
            tasks,
            config: &self.config,
            habits: self.habits,
            effort: self.effort,
            set: self.numbers.picture,
        };
        let coded = crew::run(&tasks, self.config.threads);
        let done = places
            .into_iter()
            .map(|(place, state)| self.done(&tasks, &coded, place, state));
        done.collect()
    }

    /// The part of the coded pictures that belongs to a unit.
    fn done(&self, tasks: &Tasks, coded: &[Coded<Tasks>], place: Range<usize>, mut state: State) -> Done {
        state.settle(|task| Arc::clone(coded[task].decided.stored.as_ref().expect("a picture for others")));
        let bit = if self.config.reorders() {
            f64::from(self.unused_bit_worth())
        } else {
            f64::from(bit_worth(self.base_qp)) * GROUP_BIT_WORTH
        };
        let delay = if self.config.reorders() { DELAY } else { 0 };
        let (tasks, coded) = (&tasks.tasks[place.clone()], &coded[place]);
        let packets = tasks.iter().zip(coded).map(|(task, coded)| EncodedPacket {
            pts: task.number,
            // moved behind the packets in front of the unit later
            dts: -delay,
            key: task.role == Role::Key,
            data: coded.written.clone(),
        });
        Done {
            packets: packets.collect(),
            cost: coded
                .iter()
                .map(|coded| coded.decided.error + (coded.written.len() * 8) as f64 * bit)
                .sum(),
            state,
            #[cfg(test)]
            shown: coded.iter().map(|coded| Arc::clone(&coded.decided.shown)).collect(),
        }
    }

    /// Hands out the first unit that waits.
    fn accept(&mut self, done: Done) {
        let sizes = done.sizes();
        let is_key = done.packets.first().is_some_and(|packet| packet.key);
        self.state = done.state;
        for mut packet in done.packets {
            packet.dts += self.coded;
            self.coded += 1;
            self.ready.push_back(packet);
        }
        #[cfg(test)]
        self.shown.extend(done.shown);
        self.waiting.drain(..sizes.len());
        self.ahead.forget(self.count - self.waiting.len() as i64);
        if let Some(rate) = &mut self.rate {
            if let [bytes] = sizes[..] {
                rate.update(bytes, is_key);
            } else {
                rate.update_group(&sizes);
            }
        }
    }

    /// Codes the first unit again while it is far too large for the bit rate or for the buffer of a decoder.
    fn fit(&mut self, unit: &Unit, mut done: Done) -> Done {
        let size = unit.pictures.len();
        let key = self.waiting[0].key;
        let mut retries = 0;
        while let Some(rate) = &mut self.rate {
            let is_too_large = retries < MOST_RETRIES && rate.retry(done.sizes().iter().sum(), size, key);
            retries = if is_too_large { retries + 1 } else { MOST_RETRIES };
            if !is_too_large && !rate.refit(&done.sizes()) {
                break;
            }
            self.update_quantiser();
            done = self.code(std::slice::from_ref(unit), false).remove(0);
        }
        done
    }

    /// Codes the first group in both ways and keeps the better one.
    fn try_both(&mut self) -> Done {
        let units = [true, false].map(|grouped| Unit {
            pictures: 0..LARGEST,
            grouped,
        });
        let mut done = self.code(&units, true);
        let (apart, grouped) = (done.remove(1), done.remove(0));
        self.habit.learn(apart.cost, grouped.cost);
        if self.habit.is_grouped() { grouped } else { apart }
    }

    /// The next units that can be coded together, as far as enough pictures wait behind them, or all.
    fn next_units(&self, all: bool) -> Vec<Unit> {
        let needed = if self.config.reorders() { AHEAD } else { 0 };
        let most = self.units_at_once();
        let mut units: Vec<Unit> = Vec::new();
        let mut groups = self.habit.groups_until_trial();
        let mut first = 0;
        while units.len() < most && first < self.waiting.len() {
            let size = self.unit(first);
            let behind = self.waiting.len() - first - size;
            let is_whole = needed == 0 || self.waiting[first].key || size == LARGEST || behind > 0;
            if !all && (!is_whole || behind < needed) {
                break;
            }
            if size == LARGEST {
                // the trial of a group shows how the ones behind it are coded
                if groups == 0 && !units.is_empty() {
                    break;
                }
                groups = groups.saturating_sub(1);
            }
            units.push(Unit {
                pictures: first..first + size,
                grouped: self.habit.is_grouped(),
            });
            if size == LARGEST && self.habit.wants_trial() {
                break;
            }
            first += size;
        }
        units
    }

    fn units_at_once(&self) -> usize {
        if self.rate.is_some() || !self.config.reorders() {
            1
        } else if self.mb_width * self.mb_height < LARGE {
            UNITS_AT_ONCE
        } else {
            LARGE_UNITS_AT_ONCE
        }
    }

    /// Codes the first units that wait.
    fn code_next(&mut self, units: &[Unit]) {
        self.update_quantiser();
        let [first, ..] = units else { return };
        if first.pictures.len() == LARGEST && self.habit.wants_trial() {
            let done = self.try_both();
            let done = self.fit(
                &Unit {
                    pictures: first.pictures.clone(),
                    grouped: self.habit.is_grouped(),
                },
                done,
            );
            return self.accept(done);
        }
        let mut done = self.code(units, false).into_iter();
        for unit in units {
            let Some(mut done) = done.next() else { break };
            if unit.pictures.len() == LARGEST {
                if self.habit.wants_trial() {
                    // the group before was so different that this one has to be coded in both ways
                    break;
                }
                self.habit.follow(done.cost);
            }
            if units.len() == 1 {
                done = self.fit(unit, done);
            }
            self.accept(done);
        }
    }

    /// Codes the pictures that wait as far as enough others wait behind them, or all.
    fn encode_waiting(&mut self, all: bool) {
        let needed = if self.config.reorders() {
            self.units_at_once() * LARGEST + AHEAD
        } else {
            1
        };
        while !self.waiting.is_empty() && (all || self.waiting.len() >= needed) {
            if self.config.reorders() {
                self.find_cuts(all);
            }
            self.plan_keys();
            let units = self.next_units(all);
            if units.is_empty() {
                break;
            }
            self.code_next(&units);
        }
    }
}

fn qp_offset(role: Role) -> i32 {
    match role {
        Role::Key => -KEY_QP_DROP,
        Role::Forward => 0,
        Role::Middle => MIDDLE_QP_RISE,
        Role::Leaf => LEAF_QP_RISE,
    }
}

impl VideoEncoder for H264Encoder {
    fn codec(&self) -> Codec {
        Codec::H264
    }

    fn codec_config(&self) -> Vec<u8> {
        self.sets.avc_configuration()
    }

    fn send(&mut self, frame: &Frame) -> Result<()> {
        check_frame(frame, &self.config)?;
        if self.count == 0 {
            let look = self.look;
            let look = look.unwrap_or_else(|| Look::of_colors(frame.full_range, frame.color_codes));
            self.sets = ParameterSets::new(&self.config, self.mb_width, self.mb_height, look, self.numbers);
        }
        let source = Arc::new(self.source_picture(frame));
        if self.config.reorders() {
            self.ahead.add(self.count, &source);
        }
        self.waiting.push_back(Waiting {
            source,
            cut: None,
            key: false,
        });
        self.count += 1;
        self.encode_waiting(false);
        Ok(())
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        self.encode_waiting(true);
        Ok(())
    }
}
