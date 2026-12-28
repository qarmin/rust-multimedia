//! The pictures that decoders keep, and the coding of the next one from them.

use std::sync::Arc;

use crate::encoders::{
    av1::{
        engine::{
            cdf::CdfContext,
            effort::Effort,
            headers::StreamParams,
            picture::{Planes, Reference},
            pixel::Pixel,
        },
        tasks::{Tasks, Work},
    },
    common::{CodedPicture, crew, side_by_side::Links},
};

/// Numbers of references in the syntax: the picture before, an older one and a later one.
pub const LAST: u8 = 1;
pub const GOLDEN: u8 = 4;
pub const LATER: u8 = 7;
pub const SLOTS: usize = 8;
const EVERY_SLOT: u8 = u8::MAX;

/// A picture that others may be predicted from.
pub struct Kept<S> {
    pub reference: Reference<S>,
    pub order: u32,
    pub quantizer: u8,
    pub probabilities: Arc<CdfContext>,
    #[cfg(test)]
    pub recon: Recon,
}

pub type Slots<S> = [Option<Arc<Kept<S>>>; SLOTS];

/// How a picture is coded.
pub struct Role {
    pub is_key: bool,
    pub is_shown: bool,
    /// Number in the order of showing.
    pub order: u32,
    pub quantizer: u8,
    /// The slot that keeps the picture.
    pub keep: Option<u8>,
    /// Numbers of references with their slots, `LAST` among them.
    pub references: Vec<(u8, u8)>,
    pub pairs: Vec<[u8; 2]>,
}

impl Role {
    /// The slots that keep the picture, one bit each.
    pub fn refresh(&self) -> u8 {
        if self.is_key {
            EVERY_SLOT
        } else {
            self.keep.map_or(0, |slot| 1 << slot)
        }
    }
}

/// The samples that a decoder shows, one plane after the other.
#[cfg(test)]
pub type Recon = Vec<u8>;
#[cfg(not(test))]
pub type Recon = ();

pub struct Stream<S> {
    pub params: StreamParams,
    pub slots: Slots<S>,
    pub lambda: f32,
    threads: usize,
    pub effort: Effort,
}

impl<S> Clone for Stream<S> {
    fn clone(&self) -> Self {
        Self {
            slots: self.slots.clone(),
            ..*self
        }
    }
}

impl<S: Pixel> Stream<S> {
    pub fn new(params: StreamParams, lambda: f32, threads: usize, effort: Effort) -> Self {
        Self {
            params,
            slots: [const { None }; SLOTS],
            lambda,
            threads,
            effort,
        }
    }

    /// Visible size in samples.
    pub const fn size(&self) -> (usize, usize) {
        (self.params.width as usize, self.params.height as usize)
    }

    #[cfg(test)]
    pub fn recon(&self, slot: u8) -> Recon {
        let kept = self.slots[usize::from(slot)].as_ref();
        kept.map(|kept| kept.recon.clone()).unwrap_or_default()
    }

    /// Codes pictures and returns the state behind them.
    pub fn code_works(
        &self,
        work: Vec<Work<S>>,
        links: Vec<Links>,
        threads: usize,
    ) -> (Self, Vec<CodedPicture<Recon>>) {
        let tasks = Tasks {
            stream: self,
            work,
            links,
        };
        let coded = crew::run(&tasks, threads);
        let mut after = self.clone();
        let coded = tasks.work.iter().zip(coded).map(|(work, coded)| {
            let decided = Arc::into_inner(coded.decided).expect("nobody else holds a picture any more");
            if let (Work::Code { role, .. }, Some(kept)) = (work, decided.kept) {
                let refresh = role.refresh();
                let slots = after.slots.iter_mut().enumerate();
                for (_, slot) in slots.filter(|(index, _)| refresh >> index & 1 != 0) {
                    *slot = Some(Arc::clone(&kept));
                }
            }
            CodedPicture {
                data: decided.data,
                error: decided.error,
                recon: decided.recon,
            }
        });
        let coded = coded.collect();
        (after, coded)
    }

    /// Codes a picture that nothing waits for.
    pub fn code_as(&mut self, source: &Planes<S>, role: Role) -> CodedPicture<Recon> {
        let links = Links {
            needs: Vec::new(),
            rank: 0,
        };
        let (after, mut coded) = self.code_works(vec![Work::Code { source, role }], vec![links], self.threads);
        *self = after;
        coded.remove(0)
    }
}
