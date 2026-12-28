//! Types, references and order of coding for groups of pictures.

use std::{ops::Range, sync::Arc};

use crate::encoders::hevc::engine::{
    crew::{Link, Task},
    headers::{Rps, SliceKind},
    picture::{Anchor, Order, Planes},
    pixel::Pixel,
};

/// A picture to code, by its place in the video.
#[derive(Clone)]
pub struct Source<S> {
    pub display: usize,
    pub planes: Arc<Planes<S>>,
}

/// A picture with those it is predicted from, by their places in the video.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Step {
    pub display: usize,
    pub refs: [Option<usize>; 2],
}

/// What a decoder has at some point.
#[derive(Clone)]
pub struct Place<S> {
    idr_display: usize,
    kept: Vec<(usize, Link<S>)>,
}

/// Collects the tasks for pictures that are coded together.
pub struct Planner<S> {
    idr_display: usize,
    /// Pictures that a decoder still has, oldest first.
    kept: Vec<(usize, Link<S>)>,
    pub tasks: Vec<Task<S>>,
    /// One for each task.
    pub steps: Vec<Step>,
}

/// A picture of a pyramid of B pictures with its references.
struct Level {
    index: usize,
    refs: [usize; 2],
    is_reference: bool,
}

/// Codes the pictures of a range between two references as a pyramid: the middle one first, as a reference when pictures remain on both sides.
fn plan_pyramid<S>(sources: &[Source<S>], range: Range<usize>, bounds: [usize; 2], out: &mut Vec<Level>) {
    if range.is_empty() {
        return;
    }
    let mid = range.start + range.len() / 2;
    let display = sources[mid].display;
    out.push(Level {
        index: mid,
        refs: bounds,
        is_reference: range.len() > 1,
    });
    plan_pyramid(sources, range.start..mid, [bounds[0], display], out);
    plan_pyramid(sources, mid + 1..range.end, [display, bounds[1]], out);
}

impl<S: Pixel> Planner<S> {
    /// Takes back all but the first tasks.
    pub fn shorten(&mut self, count: usize) {
        self.tasks.truncate(count);
        self.steps.truncate(count);
    }

    /// Goes on behind `before`, in the sequence that began with the picture `idr_display`.
    pub fn new(idr_display: usize, before: Option<&Arc<Anchor<S>>>) -> Self {
        let kept = before.map(|anchor| (anchor.display, Link::Coded(Arc::clone(anchor))));
        Self {
            idr_display,
            kept: kept.into_iter().collect(),
            tasks: Vec::new(),
            steps: Vec::new(),
        }
    }

    /// What the decoder has now, to come back to with [`Self::return_to`].
    pub fn place(&self) -> Place<S> {
        Place {
            idr_display: self.idr_display,
            kept: self.kept.clone(),
        }
    }

    pub fn return_to(&mut self, place: Place<S>) {
        self.idr_display = place.idr_display;
        self.kept = place.kept;
    }

    pub fn add_key(&mut self, source: &Source<S>) {
        self.idr_display = source.display;
        self.kept.clear();
        self.add(source, SliceKind::Idr, [None; 2], true);
    }

    /// Every picture after the one before it.
    pub fn add_apart(&mut self, sources: &[Source<S>]) {
        for source in sources {
            self.add_forward(source);
            self.kept.retain(|&(display, _)| display == source.display);
        }
    }

    /// The last picture first, and the others between it and the one before the group.
    pub fn add_group(&mut self, sources: &[Source<S>]) {
        let Some((last, between)) = sources.split_last() else {
            return;
        };
        let before = self.kept.last().map_or(0, |&(display, _)| display);
        self.add_forward(last);
        let mut steps = Vec::new();
        plan_pyramid(between, 0..between.len(), [before, last.display], &mut steps);
        for (index, step) in steps.iter().enumerate() {
            let is_needed =
                |display| display == last.display || steps[index..].iter().any(|step| step.refs.contains(&display));
            self.kept.retain(|&(display, _)| is_needed(display));
            let refs = step.refs.map(Some);
            self.add(&between[step.index], SliceKind::B, refs, step.is_reference);
        }
        self.kept.retain(|&(display, _)| display == last.display);
    }

    fn add_forward(&mut self, source: &Source<S>) {
        let before = self.kept.last().map(|&(display, _)| display);
        self.add(source, SliceKind::P, [before, None], true);
    }

    fn add(&mut self, source: &Source<S>, kind: SliceKind, refs: [Option<usize>; 2], is_reference: bool) {
        let order_of = |display: usize| (display - self.idr_display) as i32;
        let poc = order_of(source.display);
        let mut rps = Rps::default();
        for &(display, _) in &self.kept {
            let distance = order_of(display) - poc;
            let side = if distance < 0 {
                &mut rps.negative
            } else {
                &mut rps.positive
            };
            side.push((distance.unsigned_abs(), refs.contains(&Some(display))));
        }
        rps.negative.sort_unstable();
        rps.positive.sort_unstable();
        let link = |display: usize| {
            let mut kept = self.kept.iter();
            kept.find(|&&(kept, _)| kept == display).map(|(_, link)| link.clone())
        };
        let task = Task {
            refs: refs.map(|display| display.and_then(link)),
            order: Order {
                kind,
                display: source.display,
                qp: 0,
                zone_qps: Vec::new(),
                poc,
                ref_poc: refs.map(|display| display.map_or(0, order_of)),
                rps,
                is_reference,
                source: Arc::clone(&source.planes),
            },
        };
        if is_reference {
            self.kept.push((source.display, Link::Task(self.tasks.len())));
        }
        self.tasks.push(task);
        self.steps.push(Step {
            display: source.display,
            refs,
        });
    }
}
