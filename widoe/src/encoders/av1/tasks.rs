//! The pictures that are coded together, as work for several threads.

use std::sync::Arc;

#[cfg(test)]
use crate::encoders::av1::engine::picture::cropped;
use crate::encoders::{
    av1::{
        engine::{
            block::Task,
            candidates::Later,
            cdf::{CdfContext, default_cdf},
            headers::{FrameHeader, PRIMARY_NONE, REFS_PER_FRAME, show},
            palette,
            picture::{Planes, Reference, squared_error},
            picture_coder::{Input, finish},
            pixel::Pixel,
            syntax::Rules,
            wave::Wave,
        },
        stream::{Kept, Recon, Role, Slots, Stream},
    },
    common::{crew::Pictures, side_by_side::Links},
};

/// Luma samples in a unit of the grid.
const UNIT: usize = 4;

pub enum Work<'a, S> {
    Code { source: &'a Planes<S>, role: Role },
    Show { slot: u8 },
}

pub struct Tasks<'a, S> {
    pub stream: &'a Stream<S>,
    pub work: Vec<Work<'a, S>>,
    pub links: Vec<Links>,
}

/// A picture whose superblocks are being decided.
pub struct Coding<S> {
    slots: Slots<S>,
    /// The slot of every reference.
    slot_of: [u8; REFS_PER_FRAME],
    /// Numbers of the pictures in those slots.
    orders: [u32; REFS_PER_FRAME],
    primary: Option<usize>,
    probabilities: Arc<CdfContext>,
    has_palettes: bool,
    wave: Wave<S>,
}

pub enum Open<S> {
    Coding(Box<Coding<S>>),
    Shown(Option<Arc<Kept<S>>>),
}

pub struct Decided<S> {
    pub kept: Option<Arc<Kept<S>>>,
    pub data: Vec<u8>,
    pub error: f64,
    pub recon: Recon,
}

#[cfg(test)]
fn samples_of<S>(kept: Option<&Kept<S>>) -> Recon {
    kept.map(|kept| kept.recon.clone()).unwrap_or_default()
}

#[cfg(not(test))]
const fn samples_of<S>(_: Option<&Kept<S>>) -> Recon {}

impl<S: Pixel> Tasks<'_, S> {
    fn open_coding(&self, source: &Planes<S>, role: &Role, slots: Slots<S>) -> Coding<S> {
        let kept = |slot: u8| slots[usize::from(slot)].as_ref();
        let slot_of: [u8; REFS_PER_FRAME] = std::array::from_fn(|index| {
            let known = role.references.iter().find(|known| usize::from(known.0) == index + 1);
            known.or_else(|| role.references.first()).map_or(0, |known| known.1)
        });
        // pictures of a similar quantiser have similar probabilities
        let distance = |slot: u8| kept(slot).map_or(u8::MAX, |kept| kept.quantizer.abs_diff(role.quantizer));
        let primary = (0..REFS_PER_FRAME)
            .filter(|_| !role.is_key)
            .min_by_key(|&index| distance(slot_of[index]));
        let start = primary.and_then(|index| kept(slot_of[index]));
        let probabilities = start.map_or_else(
            || Arc::new(default_cdf(role.quantizer)),
            |kept| Arc::clone(&kept.probabilities),
        );
        let (width, height) = self.stream.size();
        let may_have_palettes = role.is_key || self.stream.effort.has_later_palettes;
        Coding {
            orders: slot_of.map(|slot| kept(slot).map_or(role.order, |kept| kept.order)),
            slot_of,
            primary,
            wave: Wave::new((source[0].w / UNIT, source[0].h / UNIT), Arc::clone(&probabilities)),
            probabilities,
            has_palettes: may_have_palettes && palette::suits(&source[0], width, height),
            slots,
        }
    }

    fn task<'a>(&self, source: &'a Planes<S>, role: &Role, open: &'a Coding<S>) -> Task<'a, S> {
        let mut references = [None; REFS_PER_FRAME + 1];
        for &(number, slot) in role.references.iter().filter(|_| !role.is_key) {
            references[usize::from(number)] = open.slots[usize::from(slot)].as_ref().map(|kept| &kept.reference);
        }
        let mut later: Later = [false; REFS_PER_FRAME + 1];
        for (later, order) in later[1..].iter_mut().zip(open.orders) {
            *later = order > role.order;
        }
        let steps = S::STEPS[usize::from(role.quantizer)].map(i32::from);
        Task {
            source,
            references,
            later,
            pairs: if role.is_key { Vec::new() } else { role.pairs.clone() },
            rules: Rules {
                is_key: role.is_key,
                has_compound: !role.pairs.is_empty() && !role.is_key,
                has_palettes: open.has_palettes,
            },
            effort: self.stream.effort,
            steps,
            lambda: self.stream.lambda * (steps[1] as f32).powi(2),
        }
    }

    fn finish_coding(&self, source: &Planes<S>, role: &Role, open: &Coding<S>, threads: usize) -> Decided<S> {
        let (width, height) = self.stream.size();
        let task = self.task(source, role, open);
        let output = finish(&Input {
            wave: &open.wave,
            task: &task,
            width,
            height,
            quantizer: role.quantizer,
            probabilities: &open.probabilities,
            threads,
        });
        #[cfg(test)]
        let recon = cropped(&output.recon, width, height);
        let refresh = role.refresh();
        let header = FrameHeader {
            stream: self.stream.params,
            quantizer: role.quantizer,
            is_key: role.is_key,
            is_shown: role.is_shown,
            order: role.order,
            refresh,
            slots: open.slot_of,
            orders: open.orders,
            primary: open.primary.map_or(PRIMARY_NONE, |index| index as u8),
            has_compound: task.rules.has_compound,
            has_palettes: open.has_palettes,
            deblocking: &output.deblocking,
            cdef: &output.cdef,
        };
        let kept = (refresh > 0).then(|| {
            Arc::new(Kept {
                reference: Reference::new(&output.recon, width, height, self.stream.effort.has_between),
                order: role.order,
                quantizer: role.quantizer,
                probabilities: output.probabilities,
                #[cfg(test)]
                recon: recon.clone(),
            })
        });
        Decided {
            data: header.obu(&output.tile),
            error: squared_error(source, &output.recon),
            kept,
            #[cfg(test)]
            recon,
            #[cfg(not(test))]
            recon: (),
        }
    }
}

impl<S: Pixel> Pictures for Tasks<'_, S> {
    type Open = Open<S>;
    type Decided = Decided<S>;
    type Written = ();

    fn count(&self) -> usize {
        self.work.len()
    }

    fn needs(&self, picture: usize) -> Vec<usize> {
        self.links[picture].needs.iter().map(|&(_, other)| other).collect()
    }

    fn rank(&self, picture: usize) -> usize {
        self.links[picture].rank
    }

    fn open(&self, picture: usize, needed: Vec<Arc<Decided<S>>>) -> Open<S> {
        let mut slots = self.stream.slots.clone();
        for (&(slot, _), decided) in self.links[picture].needs.iter().zip(needed) {
            slots[usize::from(slot)].clone_from(&decided.kept);
        }
        match &self.work[picture] {
            Work::Code { source, role } => Open::Coding(Box::new(self.open_coding(source, role, slots))),
            Work::Show { slot } => Open::Shown(slots[usize::from(*slot)].take()),
        }
    }

    fn work(&self, picture: usize, open: &Open<S>) {
        if let (Work::Code { source, role }, Open::Coding(open)) = (&self.work[picture], open) {
            open.wave.work(&self.task(source, role, open));
        }
    }

    fn has_room(&self, open: &Open<S>, threads: usize) -> bool {
        match open {
            Open::Coding(open) => open.wave.has_room(threads),
            Open::Shown(_) => false,
        }
    }

    fn finish(&self, picture: usize, open: &Open<S>, threads: usize) -> Decided<S> {
        match (&self.work[picture], open) {
            (Work::Code { source, role }, Open::Coding(open)) => self.finish_coding(source, role, open, threads),
            (Work::Show { slot }, Open::Shown(kept)) => Decided {
                kept: None,
                data: show(*slot),
                error: 0.0,
                recon: samples_of(kept.as_deref()),
            },
            _ => unreachable!("a picture is opened as what it is"),
        }
    }

    fn write(&self, _: usize, _: &Open<S>, _: &Decided<S>) {}
}
