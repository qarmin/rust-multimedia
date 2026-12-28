//! The part of an encoder that is the same for all formats in which pictures may be predicted from later ones: key pictures where scenes
//! begin, groups in the order that suits the video, and the bit rate.

use std::{borrow::Cow, collections::VecDeque, thread};

use crate::encoders::common::{
    config::{EncodedPacket, EncoderConfig, Speed},
    cuts::{Change, Cuts},
    group::{Coding, Groups, Order},
    group_rate::GroupRate,
    habit::Habit,
    pace::{Pace, SHORT_GROUP, USUAL_GROUP},
    side_by_side::{Job, group_jobs},
};

/// Pictures that are known behind the one that is taken.
const PICTURES_AROUND: usize = 4;
/// Pictures that another one is averaged with.
const MOST_NEIGHBOURS: usize = 4;
/// Key pictures are averaged as if the step of the quantiser were so many times larger, as more depends on them.
const KEY_STRENGTH: f64 = 1.5;
const H264_STEP_AT_ZERO: f64 = 0.625;
const H264_QP_PER_DOUBLING: f64 = 6.0;
const KEY_WEIGHT: f64 = 6.0;
/// Groups that are coded together are as many as keep all threads busy, and not more than the memory is worth.
const THREADS_PER_GROUP: usize = 3;
const MOST_GROUPS: usize = 4;
/// The same for pictures of more samples than `LARGE`, which have rows for many threads.
const MOST_LARGE_GROUPS: usize = 2;
const LARGE: u64 = 2560 * 1440;

/// A picture that was coded.
pub struct CodedPicture<R> {
    pub data: Vec<u8>,
    /// Sum of squared differences to the source.
    pub error: f64,
    /// What a decoder shows, for tests.
    pub recon: R,
}

/// Codes single pictures and holds those that others are predicted from. A clone goes on from the same state.
pub trait PictureCoder: Clone + Send + Sync {
    type Picture: Send + Sync;
    type Recon: Send + Sync;
    /// Whether `code_all` gains from more pictures than those of one group.
    const IS_SIDE_BY_SIDE: bool = false;

    /// Luma with 8 bits and the distance of its rows.
    fn luma(picture: &Self::Picture) -> (Cow<'_, [u8]>, usize);
    /// Codes a picture that others are not needed for; it fills all slots. `number` is that in the order of showing.
    fn code_key(&mut self, picture: &Self::Picture, number: u32, qp: f64) -> CodedPicture<Self::Recon>;
    /// Codes a picture of the group behind the picture that is shown as number `start`.
    fn code(&mut self, picture: &Self::Picture, coding: &Coding, start: u32, qp: f64) -> CodedPicture<Self::Recon>;
    /// Shows a picture that was coded before.
    fn show(&self, slot: u8) -> CodedPicture<Self::Recon>;
    /// Codes jobs in this order, or side by side with the same result, and returns the coder behind them.
    fn code_all(&self, jobs: &[Job<Self::Picture>], qp: f64, threads: usize) -> (Self, Vec<CodedPicture<Self::Recon>>) {
        let _ = threads;
        let mut coder = self.clone();
        let code = |job: &Job<Self::Picture>| match *job {
            Job::Key { picture, number } => coder.code_key(picture, number, qp),
            Job::Code { picture, coding, start } => coder.code(picture, &coding, start, qp),
            Job::Show { slot } => coder.show(slot),
        };
        let coded = jobs.iter().map(code).collect();
        (coder, coded)
    }
    /// The picture with its noise averaged out along the motion, the nearest neighbours first, or nothing where the coder does without.
    fn steadied(
        picture: &Self::Picture,
        neighbours: &[(&Self::Picture, i32)],
        step: f32,
        threads: usize,
    ) -> Option<Self::Picture> {
        let _ = (picture, neighbours, step, threads);
        None
    }
    /// One packet of what is sent up to a picture that is shown.
    fn packet(&self, parts: Vec<Vec<u8>>, is_key: bool) -> Vec<u8>;
    /// Squared error that a bit is worth when ways to code a group are compared. It is more than within a picture, as errors live on in the
    /// pictures predicted from it.
    fn bit_worth(qp: f64) -> f64;
}

/// A group that was coded, with the state of the encoder behind it.
struct Group<C: PictureCoder> {
    coder: C,
    groups: Groups,
    packets: Vec<Vec<u8>>,
    /// Of one picture on average: squared error and bits.
    cost: f64,
    shown: Vec<C::Recon>,
}

impl<C: PictureCoder> Group<C> {
    fn sizes(&self) -> Vec<usize> {
        self.packets.iter().map(Vec::len).collect()
    }
}

/// A key picture or a group whose turn has not come yet.
struct Unit<P> {
    is_key: bool,
    pictures: Vec<P>,
    /// Number of the first picture.
    number: u32,
}

pub struct GroupEncoder<C: PictureCoder> {
    pub coder: C,
    size: (usize, usize),
    keyframe_interval: u32,
    threads: usize,
    rate: Option<GroupRate>,
    qp: f64,
    /// Pictures that wait until those behind them are known.
    coming: VecDeque<(C::Picture, Change)>,
    /// Pictures that wait until their group is complete.
    waiting: Vec<C::Picture>,
    pace: Pace,
    /// Number of the first of them.
    count: u32,
    /// Complete groups that are coded together, as soon as there are enough of them.
    units: Vec<Unit<C::Picture>>,
    /// Pictures that are enough; none when groups are coded one after the other.
    enough: Option<usize>,
    /// Number of the next packet.
    next_packet: i64,
    last_key: u32,
    cuts: Cuts,
    groups: Groups,
    habit: Habit,
    ready: VecDeque<EncodedPacket>,
    shown: VecDeque<C::Recon>,
}

impl<C: PictureCoder> GroupEncoder<C> {
    pub fn new(config: &EncoderConfig, coder: C) -> Self {
        let rate = GroupRate::of(config, KEY_WEIGHT);
        let is_free = C::IS_SIDE_BY_SIDE && rate.is_none() && config.speed != Speed::Slow;
        let is_large = u64::from(config.width) * u64::from(config.height) > LARGE;
        let most = if is_large { MOST_LARGE_GROUPS } else { MOST_GROUPS };
        let groups = config.threads.div_ceil(THREADS_PER_GROUP).min(most);
        Self {
            coder,
            size: (config.width as usize, config.height as usize),
            keyframe_interval: config.keyframe_interval,
            threads: config.threads,
            rate,
            qp: config.rate.quality().qp(),
            coming: VecDeque::new(),
            waiting: Vec::new(),
            pace: Pace::default(),
            count: 0,
            units: Vec::new(),
            enough: (is_free && groups > 1).then_some(groups * USUAL_GROUP),
            next_packet: 0,
            last_key: 0,
            cuts: Cuts::default(),
            groups: Groups::default(),
            habit: if config.speed == Speed::Slow {
                Habit::default()
            } else {
                Habit::settled()
            },
            ready: VecDeque::new(),
            shown: VecDeque::new(),
        }
    }

    /// Whether no picture was taken in yet.
    pub fn is_new(&self) -> bool {
        self.count == 0 && self.coming.is_empty()
    }

    pub fn send(&mut self, picture: C::Picture) {
        let (luma, stride) = C::luma(&picture);
        let change = self.cuts.next_change((&luma, stride), self.size);
        drop(luma);
        self.coming.push_back((picture, change));
        if self.coming.len() > PICTURES_AROUND {
            self.take();
        }
    }

    /// Takes the next picture into its group.
    fn take(&mut self) {
        let number = self.count + self.waiting.len() as u32;
        let is_cut = self.coming.front().is_some_and(|coming| coming.1 == Change::Cut);
        let is_key = is_cut || number - self.last_key >= self.keyframe_interval;
        if is_key {
            // while the new picture still waits, so that the group sees where its scene ends
            self.send_group();
        }
        let Some((picture, change)) = self.coming.pop_front() else {
            return;
        };
        if is_key {
            let steadied = self.steadied(&picture, &[], KEY_STRENGTH);
            self.send_key(steadied.unwrap_or(picture), is_cut);
            return;
        }
        self.waiting.push(picture);
        self.pace.add(change);
        if self.is_group_complete() {
            self.send_group();
        }
    }

    fn is_group_complete(&self) -> bool {
        if self.rate.is_some() {
            // the quantiser is corrected after every group
            return self.waiting.len() == USUAL_GROUP;
        }
        self.pace.is_complete(self.coming.iter().map(|coming| coming.1))
    }

    /// Codes the pictures that still wait.
    pub fn flush(&mut self) {
        while !self.coming.is_empty() {
            self.take();
        }
        self.send_group();
        self.code_units();
    }

    pub fn receive(&mut self) -> Option<EncodedPacket> {
        self.ready.pop_front()
    }

    /// What decoders show for the next packet; only tests ask for it, others hold nothing in it.
    #[cfg(test)]
    pub fn next_shown(&mut self) -> Option<C::Recon> {
        self.shown.pop_front()
    }

    /// A picture that others are predicted from, without its noise. `before` are the pictures in front of it.
    fn steadied(&self, picture: &C::Picture, before: &[C::Picture], strength: f64) -> Option<C::Picture> {
        let earlier = before.iter().rev().zip((1..).map(|distance: i32| -distance));
        let later = self
            .coming
            .iter()
            .take_while(|coming| coming.1 != Change::Cut)
            .map(|coming| &coming.0)
            .zip(1..);
        let mut neighbours: Vec<_> = earlier.take(PICTURES_AROUND).chain(later).collect();
        if neighbours.is_empty() {
            return None;
        }
        neighbours.sort_by_key(|neighbour| neighbour.1.abs());
        neighbours.truncate(MOST_NEIGHBOURS);
        let step = H264_STEP_AT_ZERO * strength * (self.qp / H264_QP_PER_DOUBLING).exp2();
        C::steadied(picture, &neighbours, step as f32, self.threads)
    }

    fn follow_rate(&mut self) {
        if let Some(rate) = &self.rate {
            self.qp = rate.qp();
        }
    }

    fn hand_out(&mut self, data: Vec<u8>, key: bool) {
        let time = self.next_packet;
        self.ready.push_back(EncodedPacket {
            pts: time,
            dts: time,
            key,
            data,
        });
        self.next_packet += 1;
    }

    fn keep_shown(&mut self, shown: impl IntoIterator<Item = C::Recon>) {
        if size_of::<C::Recon>() > 0 {
            self.shown.extend(shown);
        }
    }

    /// Keeps complete pictures until there are enough of them.
    fn queue(&mut self, pictures: Vec<C::Picture>, is_key: bool, enough: usize) {
        let number = self.count;
        self.count += pictures.len() as u32;
        self.units.push(Unit {
            is_key,
            pictures,
            number,
        });
        if self.units.iter().map(|unit| unit.pictures.len()).sum::<usize>() >= enough {
            self.code_units();
        }
    }

    fn code_units(&mut self) {
        let units = std::mem::take(&mut self.units);
        if units.is_empty() {
            return;
        }
        let mut jobs = Vec::new();
        for unit in &units {
            if unit.is_key {
                self.groups = Groups::default();
                jobs.push(Job::Key {
                    picture: &unit.pictures[0],
                    number: unit.number,
                });
            } else {
                let steps = self.groups.plan(unit.pictures.len(), self.usual_order());
                jobs.extend(group_jobs(steps, &unit.pictures, unit.number - 1));
            }
        }
        let (coder, coded) = self.coder.code_all(&jobs, self.qp, self.threads);
        let mut parts = Vec::new();
        for (job, coded) in jobs.iter().zip(coded) {
            parts.push(coded.data);
            if job.is_shown() {
                let is_key = matches!(job, Job::Key { .. });
                self.hand_out(coder.packet(std::mem::take(&mut parts), is_key), is_key);
                self.keep_shown([coded.recon]);
            }
        }
        self.coder = coder;
    }

    fn send_key(&mut self, picture: C::Picture, is_new_scene: bool) {
        self.last_key = self.count;
        if let Some(enough) = self.enough {
            self.queue(vec![picture], true, enough);
            return;
        }
        let picture = &picture;
        if is_new_scene && let Some(rate) = &mut self.rate {
            rate.aim_key(|qp| self.coder.clone().code_key(picture, self.count, qp).data.len());
        }
        self.follow_rate();
        let code = |qp: f64| {
            let mut coder = self.coder.clone();
            let coded = coder.code_key(picture, self.count, qp);
            let data = coder.packet(vec![coded.data], true);
            (coder, data, coded.recon)
        };
        let mut key = code(self.qp);
        if let Some(mut rate) = self.rate.take() {
            key = rate.in_time(key, self.qp, code, |(_, data, _)| vec![data.len()]);
            rate.spend(&[key.1.len()]);
            self.rate = Some(rate);
        }
        let (coder, data, shown) = key;
        self.coder = coder;
        self.keep_shown([shown]);
        self.groups = Groups::default();
        self.hand_out(data, true);
        self.count += 1;
    }

    /// Codes a group in one order without changing the encoder. Pictures that are shown later go out with the next one that is shown.
    fn try_group(&self, pictures: &[C::Picture], order: Order, qp: f64) -> Group<C> {
        let mut groups = self.groups.clone();
        let (mut packets, mut shown) = (Vec::with_capacity(pictures.len()), Vec::new());
        let mut parts = Vec::new();
        let mut error = 0.0;
        let steps = groups.plan(pictures.len(), order);
        let jobs: Vec<_> = group_jobs(steps, pictures, self.count - 1).collect();
        let (coder, coded) = self.coder.code_all(&jobs, qp, self.threads);
        for (coded, job) in coded.into_iter().zip(&jobs) {
            error += coded.error;
            parts.push(coded.data);
            if job.is_shown() {
                packets.push(coder.packet(std::mem::take(&mut parts), false));
                shown.push(coded.recon);
            }
        }
        let bits = packets.iter().map(Vec::len).sum::<usize>() * 8;
        Group {
            coder,
            groups,
            packets,
            cost: (error + C::bit_worth(qp) * bits as f64) / pictures.len() as f64,
            shown,
        }
    }

    const fn usual_order(&self) -> Order {
        if self.habit.is_grouped() {
            Order::Middles
        } else {
            Order::Row
        }
    }

    /// Codes the pictures that wait in the order that suits the video, which is tried from time to time.
    fn send_group(&mut self) {
        let mut pictures = std::mem::take(&mut self.waiting);
        self.pace.clear();
        let Some((last, before)) = pictures.split_last() else {
            return;
        };
        self.follow_rate();
        let steadied = self.steadied(last, before, 1.0);
        if let (Some(last), Some(steadied)) = (pictures.last_mut(), steadied) {
            *last = steadied;
        }
        if let Some(enough) = self.enough {
            self.queue(pictures, false, enough);
            return;
        }
        let is_trial = pictures.len() >= SHORT_GROUP && self.habit.wants_trial();
        let mut group = if is_trial {
            let [row, middles] = self.try_both(&pictures);
            self.habit.learn(row.cost, middles.cost);
            if self.habit.is_grouped() { middles } else { row }
        } else {
            self.try_group(&pictures, self.usual_order(), self.qp)
        };
        if !is_trial && pictures.len() >= SHORT_GROUP {
            self.habit.follow(group.cost);
        }
        if let Some(mut rate) = self.rate.take() {
            let code = |qp: f64| self.try_group(&pictures, self.usual_order(), qp);
            group = rate.near_share(group, pictures.len(), code, Group::sizes);
            rate.spend(&group.sizes());
            self.rate = Some(rate);
        }
        self.keep_shown(group.shown);
        self.coder = group.coder;
        self.groups = group.groups;
        self.count += pictures.len() as u32;
        for data in group.packets {
            self.hand_out(data, false);
        }
    }

    fn try_both(&self, pictures: &[C::Picture]) -> [Group<C>; 2] {
        if self.threads < 2 {
            return [Order::Row, Order::Middles].map(|order| self.try_group(pictures, order, self.qp));
        }
        thread::scope(|scope| {
            let row = scope.spawn(|| self.try_group(pictures, Order::Row, self.qp));
            let middles = self.try_group(pictures, Order::Middles, self.qp);
            [row.join().expect("no panic in the other thread"), middles]
        })
    }
}
