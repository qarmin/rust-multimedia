//! The order in which pictures of 8x8 transforms are coded: key pictures where scenes begin, pictures predicted from the one before, and, where
//! the container allows it and it pays off, others between them that are predicted from both sides.

use std::{collections::VecDeque, sync::Arc, thread};

use super::{
    macroblock::LUMA_BLOCKS,
    motion::{Reach, Vector, motion_field},
    picture::Picture,
};
use crate::encoders::common::{
    config::{EncodedPacket, EncoderConfig},
    cuts::Cuts,
    group_rate::GroupRate,
    habit::Habit,
};

/// Pictures that are coded together: each for itself or as groups of one of these lengths, whose last picture is known to the others.
const WINDOW: usize = 4;
const GROUP_LENGTHS: [usize; 2] = [2, 4];
/// Key pictures are coded this many steps of the H.264 quantiser finer than the others, as all others depend on them.
const KEY_QP_DROP: f64 = 3.0;
/// Pictures that nothing is predicted from are coded this many steps coarser.
const BETWEEN_QP_RISE: f64 = 4.0;
/// A key picture may take this many times the share of another one.
const KEY_WEIGHT: f64 = 6.0;
/// Squared error that a bit is worth when ways to code a group are compared, for a quantiser of one of H.264.
const BIT_WORTH: f64 = 2.5;
const QP_PER_DOUBLED_WORTH: f64 = 3.0;
const QP_WITHOUT_STEP: f64 = 12.0;

/// How a macroblock was predicted from the reference before its picture.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Movement {
    /// Of each quarter.
    pub vectors: [Vector; LUMA_BLOCKS],
    /// Nothing was coded for it.
    pub is_skipped: bool,
}

/// A picture as a decoder has it, with what others need when they are predicted from it.
#[derive(Debug)]
pub struct Reference {
    /// In the order of showing.
    pub number: i64,
    pub picture: Picture,
    /// Halves were rounded down in its prediction, for codecs that take turns with it.
    pub round_down: bool,
    pub movements: Vec<Movement>,
}

/// What a picture is predicted from.
#[derive(Clone, Copy)]
pub enum Kind<'a> {
    Key,
    Predicted(&'a Reference),
    /// The nearest known pictures before and after it.
    Between([&'a Reference; 2]),
}

/// A picture to code.
#[derive(Clone, Copy)]
pub struct Task<'a> {
    pub source: &'a Picture,
    pub kind: Kind<'a>,
    /// In the order of showing.
    pub number: i64,
    /// The number of the last key picture, which is this one for a key picture.
    pub last_key: i64,
    /// The quantiser on the scale of H.264.
    pub qp: f64,
    pub threads: usize,
}

impl Task<'_> {
    /// Where each macroblock is found in the pictures before and after this one.
    pub fn motion_fields(&self, bit_price: i32, reach: Reach) -> [Vec<Vector>; 2] {
        // the search begins with the vectors of a known picture, shortened to the distance of the reference
        let field = |reference: &Reference, known: &Reference, share: [i64; 2]| {
            let hint = |index: usize| {
                let vector = known.movements.get(index)?.vectors[0];
                Some(vector.map(|part| (i64::from(part) * share[0] / share[1]) as i32))
            };
            let [reference, source] = [&reference.picture.planes[0], &self.source.planes[0]];
            motion_field(reference, source, hint, bit_price, reach)
        };
        match self.kind {
            Kind::Key => [Vec::new(), Vec::new()],
            Kind::Predicted(before) => [field(before, before, [1, 1]), Vec::new()],
            Kind::Between(around @ [before, after]) => {
                let way = |reference: &Reference| [self.number - reference.number, after.number - before.number];
                around.map(|reference| field(reference, after, way(reference)))
            }
        }
    }
}

pub trait PictureCoder: Sync {
    fn code(&self, task: Task<'_>) -> (Vec<u8>, Reference);
}

struct Coded {
    data: Vec<u8>,
    result: Arc<Reference>,
    key: bool,
}

/// Pictures that are coded together, in the order of coding.
struct Group {
    pictures: Vec<Coded>,
    cost: f64,
}

impl Group {
    fn sizes(&self) -> Vec<usize> {
        self.pictures.iter().map(|coded| coded.data.len()).collect()
    }

    fn size(&self) -> usize {
        self.sizes().iter().sum()
    }
}

pub struct Stream {
    size: (usize, usize),
    /// The quantiser that the quality stands for.
    qp: f64,
    keyframe_interval: i64,
    threads: usize,
    reorder: bool,
    rate: Option<GroupRate>,
    waiting: Vec<Picture>,
    /// Number of the first picture that waits.
    count: i64,
    coded: i64,
    last_key: i64,
    reference: Option<Arc<Reference>>,
    cuts: Cuts,
    is_new_scene: bool,
    habit: Habit,
    /// Pictures of a group, as found by the last trial.
    group_length: usize,
    ready: VecDeque<(EncodedPacket, Arc<Reference>)>,
}

fn squared_error(a: &Picture, b: &Picture) -> f64 {
    let planes = a.planes.iter().zip(&b.planes);
    let rows = planes.flat_map(|(a, b)| a.samples.chunks(a.width).zip(b.samples.chunks(b.width)));
    let sum: u64 = rows
        .map(|(a, b)| {
            let squares = a.iter().zip(b).map(|(&a, &b)| u32::from(a.abs_diff(b)).pow(2));
            u64::from(squares.sum::<u32>())
        })
        .sum();
    sum as f64
}

impl Stream {
    pub fn new(config: &EncoderConfig) -> Self {
        Self {
            size: (config.width as usize, config.height as usize),
            qp: config.rate.quality().qp(),
            keyframe_interval: i64::from(config.keyframe_interval),
            threads: config.threads,
            reorder: config.reorders(),
            rate: GroupRate::of(config, KEY_WEIGHT),
            waiting: Vec::new(),
            count: 0,
            coded: 0,
            last_key: 0,
            reference: None,
            cuts: Cuts::default(),
            is_new_scene: false,
            habit: Habit::default(),
            group_length: 1,
            ready: VecDeque::new(),
        }
    }

    /// Whether no picture was taken in yet.
    pub const fn is_new(&self) -> bool {
        self.count == 0 && self.waiting.is_empty()
    }

    pub fn send(&mut self, coder: &impl PictureCoder, picture: Picture) {
        let number = self.count + self.waiting.len() as i64;
        let luma = &picture.planes[0];
        let is_cut = self.cuts.next((&luma.samples, luma.width), self.size);
        if is_cut || number - self.last_key >= self.keyframe_interval {
            self.flush(coder);
            self.last_key = number;
            self.reference = None;
            self.is_new_scene = is_cut;
        }
        self.waiting.push(picture);
        if self.reference.is_none() || self.waiting.len() == WINDOW {
            self.flush(coder);
        }
    }

    pub fn receive(&mut self) -> Option<(EncodedPacket, Arc<Reference>)> {
        self.ready.pop_front()
    }

    /// Codes the pictures that wait.
    pub fn flush(&mut self, coder: &impl PictureCoder) {
        let pictures = std::mem::take(&mut self.waiting);
        if pictures.is_empty() {
            return;
        }
        let mut group = self.code_first(coder, &pictures);
        if let Some(mut rate) = self.rate.take() {
            let code = |qp: f64| self.code(coder, &pictures, self.group_length, qp);
            group = if self.reference.is_some() {
                rate.near_share(group, pictures.len(), code, Group::sizes)
            } else {
                let qp = rate.qp();
                rate.in_time(group, qp, code, Group::sizes)
            };
            rate.spend(&group.sizes());
            self.rate = Some(rate);
        }
        self.count += pictures.len() as i64;
        for coded in group.pictures {
            self.hand_out(coded);
        }
    }

    /// Codes pictures with the quantiser that is expected to fit, and as groups of the length that suits the video.
    fn code_first(&mut self, coder: &impl PictureCoder, pictures: &[Picture]) -> Group {
        if self.is_new_scene
            && let Some(mut rate) = self.rate.take()
        {
            rate.aim_key(|qp| self.code(coder, pictures, 1, qp).size());
            self.rate = Some(rate);
        }
        self.is_new_scene = false;
        let qp = self.rate.as_ref().map_or(self.qp, GroupRate::qp);
        let may_group = self.reorder && pictures.len() == WINDOW;
        if may_group && self.habit.wants_trial() {
            return self.try_lengths(coder, pictures, qp);
        }
        let group = self.code(coder, pictures, self.group_length, qp);
        if may_group {
            self.habit.follow(group.cost);
        }
        group
    }

    /// Codes pictures as groups of every length and goes on with the best one.
    fn try_lengths(&mut self, coder: &impl PictureCoder, pictures: &[Picture], qp: f64) -> Group {
        let row = self.code(coder, pictures, 1, qp);
        let apart = row.cost;
        let (mut best, mut grouped) = (row, f64::MAX);
        self.group_length = 1;
        for length in GROUP_LENGTHS {
            let group = self.code(coder, pictures, length, qp);
            grouped = grouped.min(group.cost);
            if group.cost < best.cost {
                best = group;
                self.group_length = length;
            }
        }
        self.habit.learn(apart, grouped);
        best
    }

    fn hand_out(&mut self, coded: Coded) {
        let Coded { data, result, key } = coded;
        if self.reference.as_ref().is_none_or(|known| known.number < result.number) {
            self.reference = Some(Arc::clone(&result));
        }
        let packet = EncodedPacket {
            pts: result.number,
            dts: self.coded - i64::from(self.reorder),
            key,
            data,
        };
        self.coded += 1;
        self.ready.push_back((packet, result));
    }

    fn task<'a>(&self, pictures: &'a [Picture], place: usize, kind: Kind<'a>, qp: f64) -> Task<'a> {
        Task {
            source: &pictures[place],
            kind,
            number: self.count + place as i64,
            last_key: self.last_key,
            qp: match kind {
                Kind::Key => qp - KEY_QP_DROP,
                Kind::Predicted(_) => qp,
                Kind::Between(_) => qp + BETWEEN_QP_RISE,
            },
            threads: self.threads,
        }
    }

    /// Codes pictures as groups of up to `length`.
    fn code(&self, coder: &impl PictureCoder, pictures: &[Picture], length: usize, qp: f64) -> Group {
        let coded = |(data, result): (Vec<u8>, Reference), key| Coded {
            data,
            result: Arc::new(result),
            key,
        };
        let mut out: Vec<Coded> = Vec::with_capacity(pictures.len());
        let mut before = self.reference.clone();
        for start in (0..pictures.len()).step_by(length) {
            let last = (start + length).min(pictures.len()) - 1;
            let kind = before.as_deref().map_or(Kind::Key, Kind::Predicted);
            let next = coded(coder.code(self.task(pictures, last, kind, qp)), before.is_none());
            let after = Arc::clone(&next.result);
            out.push(next);
            if let Some(before) = &before {
                let kind = Kind::Between([&**before, &*after]);
                let tasks: Vec<_> = (start..last)
                    .map(|place| self.task(pictures, place, kind, qp))
                    .collect();
                out.extend(
                    side_by_side(coder, &tasks)
                        .into_iter()
                        .map(|picture| coded(picture, false)),
                );
            }
            before = Some(after);
        }
        let first = self.count;
        let error: f64 = out
            .iter()
            .map(|coded| squared_error(&pictures[(coded.result.number - first) as usize], &coded.result.picture))
            .sum();
        let bit = BIT_WORTH * ((qp - QP_WITHOUT_STEP) / QP_PER_DOUBLED_WORTH).exp2();
        let bits = out.iter().map(|coded| coded.data.len() * 8).sum::<usize>();
        Group {
            pictures: out,
            cost: (error + bit * bits as f64) / pictures.len() as f64,
        }
    }
}

/// Codes pictures that do not depend on each other.
fn side_by_side(coder: &impl PictureCoder, tasks: &[Task<'_>]) -> Vec<(Vec<u8>, Reference)> {
    let Some((first, others)) = tasks.split_first() else {
        return Vec::new();
    };
    if first.threads < 2 {
        return tasks.iter().map(|&task| coder.code(task)).collect();
    }
    let threads = first.threads.div_ceil(tasks.len());
    let share = |task: Task<'_>| coder.code(Task { threads, ..task });
    thread::scope(|scope| {
        #[expect(
            clippy::needless_collect,
            reason = "all threads begin before the first one is waited for"
        )]
        let workers: Vec<_> = others.iter().map(|&task| scope.spawn(move || share(task))).collect();
        let first = share(*first);
        let others = workers
            .into_iter()
            .map(|worker| worker.join().expect("no panic in the other threads"));
        std::iter::once(first).chain(others).collect()
    })
}
