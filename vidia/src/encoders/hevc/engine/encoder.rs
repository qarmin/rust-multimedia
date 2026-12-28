//! From pictures in the order of the video to packets: which pictures form groups, how groups are coded, and the quantiser.

use std::{
    collections::{HashMap, VecDeque},
    iter,
    ops::Range,
    sync::Arc,
};

use crate::encoders::{
    common::{Change, Cuts, Error, Habit, LONGEST_GROUP, Look, Pace, Result, SHORT_GROUP, USUAL_GROUP},
    hevc::engine::{
        Config, Packet,
        ahead::Ahead,
        crew::{self, Link, Task},
        frame::lambda_for,
        headers::SliceKind,
        picture::{Anchor, Planes, padded_size, parameter_sets},
        pixel::Pixel,
        plan::{Planner, Source},
        rate::{Forecast, Rate},
        steady::steady_unit,
    },
};

/// By which the quantisers of key pictures are lower than what the pictures behind them make of it, found by sizes at equal quality.
const KEY_DROP: f32 = 1.0;
/// Weight of the bits when ways to code a group are compared, relative to that inside of a picture.
const GROUP_BIT_WORTH: f64 = 2.0;
/// Pictures of the groups that are coded side by side, on any number of threads, so that packets always come out at the same time.
const AT_ONCE: usize = 4 * USUAL_GROUP;
/// Pictures that wait, those that are coded next and others behind them, to see what is predicted from the first ones.
const AHEAD: usize = 6 * USUAL_GROUP;
/// Where fewer groups are coded side by side.
const FEW_AHEAD: usize = 4 * USUAL_GROUP;
/// At once of pictures with more samples than `LARGE`, which take much memory and have rows for many threads.
const LARGE_AT_ONCE: usize = 2 * USUAL_GROUP;
/// Units ahead when no picture is predicted from later ones.
const UNITS_AHEAD_IN_ROW: usize = 4;
const LARGE: usize = 2560 * 1440;
/// Steps of the quantiser by which a block is coded finer when its error counts twice.
const QP_PER_WEIGHT: f32 = 2.5;
/// Steps by which a block that nothing is predicted from is coded coarser than asked for.
const LAST_QP_OFFSET: f32 = 7.0;
const COARSEST_QP: i32 = 51;
const QP_OF_STEP_ONE: f32 = 4.0;
const QP_PER_DOUBLING: f32 = 6.0;
/// How far the quantiser of a zone may be from that of the picture; twice as much can be written.
const QP_SPREAD: i32 = 12;

/// Pictures that are planned together.
pub struct Unit<S> {
    pub sources: Vec<Source<S>>,
    pub kind: UnitKind,
    /// Whether the noise was taken out of the last picture.
    pub is_steady: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    Key,
    /// Enough pictures to tell which order suits them.
    Group,
    /// What is left in front of a key picture or at the end, or groups of one.
    Rest,
}

type Coded<S> = (Packet, Option<Arc<Anchor<S>>>);

pub struct Encoder<S> {
    cfg: Config,
    /// The last picture that later ones refer to.
    anchor: Option<Arc<Anchor<S>>>,
    pending: Vec<Source<S>>,
    waiting: VecDeque<Unit<S>>,
    pace: Pace,
    /// Pictures of units that are coded together; `None` for one unit after the other.
    at_once: Option<usize>,
    /// Pictures that have to wait before some are coded.
    ahead_of_code: usize,
    next_display: usize,
    /// The key picture of the pictures that are coded next.
    idr_display: usize,
    /// The last key picture that came in.
    last_idr: usize,
    cuts: Cuts,
    ahead: Ahead,
    rate: Option<Rate>,
    /// No more pictures come.
    is_ending: bool,
    habit: Habit,
}

fn padded_plane<S: Pixel>(src: &[S], w: usize, h: usize, pw: usize, ph: usize) -> Vec<S> {
    let mut out = vec![S::default(); pw * ph];
    for y in 0..ph {
        let sy = y.min(h - 1);
        out[y * pw..y * pw + w].copy_from_slice(&src[sy * w..sy * w + w]);
        let edge = src[sy * w + w - 1];
        out[y * pw + w..(y + 1) * pw].fill(edge);
    }
    out
}

fn plan_unit<S: Pixel>(planner: &mut Planner<S>, unit: &Unit<S>, is_grouped: bool) {
    match (unit.kind, unit.sources.as_slice()) {
        (UnitKind::Key, [source]) => planner.add_key(source),
        (_, sources) if sources.len() > 1 && is_grouped => planner.add_group(sources),
        (_, sources) => planner.add_apart(sources),
    }
}

fn sizes_of<S>(coded: &[Coded<S>]) -> Vec<usize> {
    coded.iter().map(|(packet, _)| packet.data.len()).collect()
}

/// Squared error of a sample for a quantiser when its steps are uniform.
fn allowed_error(qp: f32) -> f32 {
    ((qp - 4.0) / 3.0).exp2() / 12.0
}

impl<S: Pixel> Encoder<S> {
    pub fn new(cfg: Config) -> Result<Self> {
        if cfg.width == 0 || cfg.height == 0 || !cfg.width.is_multiple_of(2) || !cfg.height.is_multiple_of(2) {
            return Err(Error::Unsupported(
                "HEVC pictures with an odd or no width or height".into(),
            ));
        }
        if cfg.qp > 51 || cfg.b_frames >= LONGEST_GROUP {
            return Err(Error::Unsupported(
                "HEVC quantisers above 51 or more than 15 B pictures in a row".into(),
            ));
        }
        let rate = cfg
            .bitrate
            .map(|bitrate| Rate::new(bitrate.budget, bitrate.frame_duration, bitrate.buffer));
        // pictures without groups cannot be coded side by side, and with a bit rate the quantiser learns from the sizes of the groups before
        let (at_once, ahead_of_code) = if cfg.b_frames == 0 {
            (None, UNITS_AHEAD_IN_ROW)
        } else if rate.is_some() {
            (None, FEW_AHEAD)
        } else if cfg.width * cfg.height > LARGE {
            (Some(LARGE_AT_ONCE), FEW_AHEAD)
        } else {
            (Some(AT_ONCE), AHEAD)
        };
        Ok(Self {
            cfg,
            anchor: None,
            pending: Vec::new(),
            waiting: VecDeque::new(),
            pace: Pace::default(),
            at_once,
            ahead_of_code,
            next_display: 0,
            idr_display: 0,
            last_idr: 0,
            cuts: Cuts::default(),
            ahead: Ahead::default(),
            habit: if cfg.effort.tries_orders {
                Habit::default()
            } else {
                Habit::settled()
            },
            rate,
            is_ending: false,
        })
    }

    /// Has to be known before the first picture.
    pub const fn set_look(&mut self, look: Look) {
        self.cfg.look = look;
    }

    /// The parameter sets, as Annex B; packets do not repeat them.
    pub fn parameter_sets(&self) -> Vec<u8> {
        parameter_sets::<S>(&self.cfg)
    }

    /// Whether the next picture has to be a key picture.
    fn is_idr(&self, change: Change, display: usize) -> bool {
        let interval = self.cfg.idr_interval;
        display == 0 || (interval > 0 && (change == Change::Cut || display - self.last_idr >= interval))
    }

    /// Whether the pictures that wait are a group that the next one does not belong to.
    fn is_group_complete(&self, next: Change) -> bool {
        if self.cfg.b_frames == 0 {
            !self.pending.is_empty()
        } else if self.rate.is_some() {
            // the quantiser is chosen for every group
            self.pending.len() == USUAL_GROUP
        } else {
            self.pace.is_complete(iter::once(next))
        }
    }

    /// Adds one picture (planar 4:2:0, tight strides); returns the pictures that became ready in coding order.
    pub fn push(&mut self, [y, u, v]: &Planes<S>) -> Vec<Packet> {
        let Config { width, height, .. } = self.cfg;
        let (cw, ch) = (width / 2, height / 2);
        debug_assert!(y.len() == width * height && u.len() == cw * ch && v.len() == cw * ch);
        let (pw, ph) = padded_size(&self.cfg);
        let planes: Planes<S> = [
            padded_plane(y, width, height, pw, ph),
            padded_plane(u, cw, ch, pw / 2, ph / 2),
            padded_plane(v, cw, ch, pw / 2, ph / 2),
        ];
        let display = self.next_display;
        self.next_display += 1;
        let source = Source {
            display,
            planes: Arc::new(planes),
        };
        let change = self.cuts.next_change((&S::narrowed(y), width), (width, height));
        if self.is_idr(change, display) {
            self.last_idr = display;
            self.close_group();
            self.waiting.push_back(Unit {
                sources: vec![source],
                kind: UnitKind::Key,
                is_steady: false,
            });
        } else {
            if self.is_group_complete(change) {
                self.close_group();
            }
            self.pending.push(source);
            self.pace.add(change);
        }
        let mut out = Vec::new();
        while self.waiting.iter().map(|unit| unit.sources.len()).sum::<usize>() >= self.ahead_of_code {
            self.code_next(&mut out);
        }
        out
    }

    fn close_group(&mut self) {
        let sources = std::mem::take(&mut self.pending);
        self.pace.clear();
        if !sources.is_empty() {
            let is_group = self.cfg.b_frames > 0 && sources.len() >= SHORT_GROUP;
            let kind = if is_group { UnitKind::Group } else { UnitKind::Rest };
            self.waiting.push_back(Unit {
                sources,
                kind,
                is_steady: false,
            });
        }
    }

    /// Codes the pictures that wait.
    pub fn flush(&mut self) -> Vec<Packet> {
        self.close_group();
        self.is_ending = true;
        let mut out = Vec::new();
        while !self.waiting.is_empty() {
            self.code_next(&mut out);
        }
        out
    }

    /// Codes the first unit in both ways when it is time for it, else as many units as possible in the usual way.
    fn code_next(&mut self, out: &mut Vec<Packet>) {
        self.steady_next();
        let is_group = self.waiting.front().is_some_and(|unit| unit.kind == UnitKind::Group);
        if is_group && self.habit.wants_trial() {
            self.try_both(out);
        } else {
            self.code_usual(out);
        }
    }

    /// Takes the noise out of the references that are coded next. What `ahead` knows about them stays as it is, which costs no size.
    fn steady_next(&mut self) {
        if self.cfg.b_frames == 0 {
            // every picture is the last one of its unit then
            return;
        }
        let (width, _) = padded_size(&self.cfg);
        let step = ((self.base_qp() as f32 - QP_OF_STEP_ONE) / QP_PER_DOUBLING).exp2();
        for index in 0..self.units_at_once() {
            steady_unit(&mut self.waiting, index, width, step, self.cfg.threads);
        }
    }

    fn expect(&mut self, expected: Vec<(usize, Forecast)>) {
        if let Some(rate) = &mut self.rate {
            for (display, forecast) in expected {
                rate.expect(display, forecast);
            }
        }
    }

    fn planner(&self) -> Planner<S> {
        Planner::new(self.idr_display, self.anchor.as_ref())
    }

    /// Sets the quantisers of the tasks from `first` on, by what the pictures behind them will take from theirs. With a bit rate their general level is
    /// looked for as well if `chooses`.
    fn weigh(
        &mut self,
        planner: &mut Planner<S>,
        first: usize,
        is_grouped: bool,
        chooses: bool,
    ) -> Vec<(usize, Forecast)> {
        let count = planner.tasks.len();
        for unit in &self.waiting {
            plan_unit(planner, unit, is_grouped);
        }
        let Self { ahead, rate, cfg, .. } = self;
        let (width, height) = padded_size(cfg);
        let (tasks, steps) = (&planner.tasks[first..], &planner.steps[first..]);
        let sources = tasks.iter().map(|task| &task.order.source);
        ahead.add(steps.iter().zip(sources), width, cfg.threads);
        ahead.compare(steps, cfg.threads);
        let forecasts = |weights: &HashMap<usize, Vec<f32>>, allowed: f32| -> Vec<Forecast> {
            let forecasts = tasks.iter().zip(steps).map(|(task, step)| {
                let bits = ahead.bits(step, &weights[&step.display], allowed);
                (task.order.kind, bits)
            });
            forecasts.collect()
        };
        if let Some(rate) = rate.as_mut().filter(|_| chooses) {
            rate.choose(self.is_ending, |qp| {
                let allowed = allowed_error(qp as f32 + LAST_QP_OFFSET);
                forecasts(&ahead.weigh(steps, allowed), allowed)
            });
        }
        let last_qp = rate.as_ref().map_or_else(|| f32::from(cfg.qp), |rate| rate.qp as f32) + LAST_QP_OFFSET;
        let allowed = allowed_error(last_qp);
        let weights = ahead.weigh(steps, allowed);
        let expected = steps.iter().map(|step| step.display).zip(forecasts(&weights, allowed));
        let expected = expected.take(count - first).collect();
        planner.shorten(count);
        for task in &mut planner.tasks[first..] {
            let order = &mut task.order;
            let logarithms = ahead.by_zone(order.display, &weights[&order.display], width, height);
            let drop = if order.kind == SliceKind::Idr { KEY_DROP } else { 0.0 };
            let qp_of = |logarithm: f32| last_qp - drop - QP_PER_WEIGHT * logarithm;
            let mean = qp_of(logarithms.iter().sum::<f32>() / logarithms.len() as f32);
            order.qp = (mean.round() as i32).clamp(0, COARSEST_QP);
            let range = (order.qp - QP_SPREAD).max(0)..=(order.qp + QP_SPREAD).min(COARSEST_QP);
            let qps = logarithms.iter().map(|&logarithm| qp_of(logarithm).round() as i32);
            order.zone_qps = qps.map(|qp| qp.clamp(*range.start(), *range.end())).collect();
        }
        expected
    }

    /// Codes a group with a P picture at its end and B pictures in front of it, and unless the forecasts leave no doubt with P pictures only as
    /// well, and keeps what is cheaper.
    fn try_both(&mut self, out: &mut Vec<Packet>) {
        let Some(unit) = self.waiting.pop_front() else {
            return;
        };
        let mut planner = self.planner();
        let before = planner.place();
        planner.add_group(&unit.sources);
        let of_group = self.weigh(&mut planner, 0, true, true);
        planner.return_to(before);
        planner.add_apart(&unit.sources);
        let of_others = self.weigh(&mut planner, unit.sources.len(), false, false);
        let mut tasks = planner.tasks;
        let bits = |forecasts: &[(usize, Forecast)]| forecasts.iter().map(|(_, (_, bits))| bits).sum::<f64>();
        if bits(&of_group) < self.cfg.effort.order_doubt * bits(&of_others) {
            tasks.truncate(unit.sources.len());
            let grouped = crew::run(&self.cfg, &tasks);
            self.habit.trust(self.cost(&grouped));
            self.expect(of_group);
            let grouped = self.in_time(&mut tasks, grouped);
            return self.finish_unit(&unit, grouped, out);
        }
        let mut grouped = crew::run(&self.cfg, &tasks);
        let apart = grouped.split_off(unit.sources.len());
        self.habit.learn(self.cost(&apart), self.cost(&grouped));
        let (coded, expected) = if self.habit.is_grouped() {
            tasks.truncate(unit.sources.len());
            (grouped, of_group)
        } else {
            tasks.drain(..unit.sources.len());
            for link in tasks.iter_mut().flat_map(|task| task.refs.iter_mut().flatten()) {
                if let Link::Task(task) = link {
                    *task -= unit.sources.len();
                }
            }
            (apart, of_others)
        };
        self.expect(expected);
        let coded = self.in_time(&mut tasks, coded);
        self.finish_unit(&unit, coded, out);
    }

    fn code_usual(&mut self, out: &mut Vec<Packet>) {
        let mut units = self.take_units();
        let mut planner = self.planner();
        let mut ranges: Vec<Range<usize>> = Vec::with_capacity(units.len());
        for unit in &units {
            let start = planner.tasks.len();
            plan_unit(&mut planner, unit, self.habit.is_grouped());
            ranges.push(start..planner.tasks.len());
        }
        let expected = self.weigh(&mut planner, 0, self.habit.is_grouped(), true);
        self.expect(expected);
        let mut tasks: Vec<Task<S>> = planner.tasks;
        let coded = crew::run(&self.cfg, &tasks);
        // with a bit rate these are the pictures of a single unit
        let mut coded = self.in_time(&mut tasks, coded).into_iter();
        for (index, range) in ranges.into_iter().enumerate() {
            let is_group = units[index].kind == UnitKind::Group;
            if is_group && self.habit.wants_trial() {
                // the group before was so different that this one has to be coded in both ways
                for unit in units.drain(index..).rev() {
                    self.waiting.push_front(unit);
                }
                return;
            }
            let coded: Vec<Coded<S>> = coded.by_ref().take(range.len()).collect();
            if is_group {
                self.habit.follow(self.cost(&coded));
            }
            self.finish_unit(&units[index], coded, out);
        }
    }

    /// Codes the pictures of a unit again with coarser quantisers as long as one of them would come too late to a player.
    fn in_time(&mut self, tasks: &mut [Task<S>], mut coded: Vec<Coded<S>>) -> Vec<Coded<S>> {
        while let Some(rate) = &mut self.rate
            && let Some(finest) = tasks.iter().map(|task| task.order.qp).min()
            && let Some(steps) = rate.steps_to_fit(finest, &sizes_of(&coded))
        {
            for task in &mut *tasks {
                let order = &mut task.order;
                let before = order.qp;
                order.qp = (before + steps).min(COARSEST_QP);
                for qp in &mut order.zone_qps {
                    *qp = (*qp + steps).min(COARSEST_QP);
                }
                rate.coarsen(order.display, order.qp - before);
            }
            coded = crew::run(&self.cfg, tasks);
        }
        coded
    }

    /// Units that are coded together, if the way to code all of them is known.
    fn units_at_once(&self) -> usize {
        let Some(at_once) = self.at_once else { return 1 };
        let mut pictures = 0;
        let is_taken = |unit: &&Unit<S>| {
            let is_taken = pictures < at_once;
            pictures += unit.sources.len();
            is_taken
        };
        self.waiting.iter().take_while(is_taken).count()
    }

    /// Units to code at once, as far as the way to code them is known.
    fn take_units(&mut self) -> Vec<Unit<S>> {
        let mut groups = self.habit.groups_until_trial();
        let mut units = Vec::new();
        let most = self.units_at_once();
        while units.len() < most
            && let Some(unit) = self.waiting.front()
        {
            if unit.kind == UnitKind::Group {
                if groups == 0 {
                    break;
                }
                groups -= 1;
            }
            units.extend(self.waiting.pop_front());
        }
        units
    }

    fn finish_unit(&mut self, unit: &Unit<S>, coded: Vec<Coded<S>>, out: &mut Vec<Packet>) {
        let is_key = unit.kind == UnitKind::Key;
        if is_key {
            self.idr_display = unit.sources[0].display;
        }
        if let Some(rate) = &mut self.rate {
            for (packet, _) in &coded {
                rate.learn(packet.display_index, (packet.data.len() * 8) as f64);
            }
            rate.send(&sizes_of(&coded));
        }
        let last = unit.sources.last().map(|source| source.display);
        for (packet, anchor) in coded {
            if anchor.is_some() && last == Some(packet.display_index) {
                self.ahead.forget(packet.display_index);
                self.anchor = anchor;
            }
            out.push(packet);
        }
    }

    /// The quantiser before [`LAST_QP_OFFSET`].
    fn base_qp(&self) -> i32 {
        self.rate
            .as_ref()
            .map_or_else(|| i32::from(self.cfg.qp), |rate| rate.qp.round() as i32)
    }

    /// Squared error and weighted bits of a picture on average.
    fn cost(&self, coded: &[Coded<S>]) -> f64 {
        let lambda = GROUP_BIT_WORTH * lambda_for(self.base_qp() + LAST_QP_OFFSET as i32);
        coded
            .iter()
            .map(|(packet, _)| packet.squared_error + lambda * (packet.data.len() * 8) as f64)
            .sum::<f64>()
            / coded.len().max(1) as f64
    }
}
