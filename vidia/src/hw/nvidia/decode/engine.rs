//! Surfaces and decoders of one stream, whatever its codec is.

use std::{collections::BTreeMap, marker::PhantomData, sync::Arc};

use super::session::{Session, StreamFormat, Submission};
use crate::{
    decoders::common::{accelerated::ShownPicture, error::Result, media::Frame},
    hw::{
        decoder::{Engine, refused},
        nvidia::cuda::Device,
    },
};

/// The surface of a number, `None` when no picture was decoded for it.
pub(super) type Find<'a> = &'a dyn Fn(u32) -> Option<i32>;

/// How the pictures of a codec are described to the driver.
pub(super) trait PictureCodec {
    type Job;

    /// Refuses what the interface cannot tell the driver.
    fn format(job: &Self::Job) -> Result<StreamFormat>;

    /// Whether the picture needs nothing from before it.
    fn starts_anew(job: &Self::Job) -> bool;

    /// The number of the surface that the picture is decoded into.
    fn target(job: &Self::Job) -> u32;

    fn describe(job: &Self::Job, find: Find<'_>, submission: &mut Submission) -> Result<()>;
}

struct Open {
    session: Arc<Session>,
    /// Surfaces that hold nothing.
    spare: Vec<i32>,
}

/// A surface that a picture was decoded into. Its session lives as long, as later pictures may be shown while a new session
/// decodes already.
struct Held {
    session: Arc<Session>,
    surface: i32,
}

pub(super) struct NvEngine<C> {
    device: Arc<Device>,
    open: Option<Open>,
    held: BTreeMap<u32, Held>,
    memory: Vec<u8>,
    codec: PhantomData<fn(C)>,
}

impl<C> NvEngine<C> {
    pub(super) const fn new(device: Arc<Device>) -> Self {
        Self {
            device,
            open: None,
            held: BTreeMap::new(),
            memory: Vec::new(),
            codec: PhantomData,
        }
    }
}

impl<C: PictureCodec> Engine<C::Job> for NvEngine<C> {
    fn decode(&mut self, job: &C::Job) -> Result<()> {
        let format = C::format(job)?;
        match &self.open {
            Some(open) if open.session.format == format => {}
            Some(_) if !C::starts_anew(job) => return Err(refused("the format changes between key pictures")),
            _ => {
                self.open = Some(Open {
                    session: Arc::new(Session::open(Arc::clone(&self.device), format)?),
                    spare: (0..format.surfaces as i32).rev().collect(),
                });
            }
        }
        let Some(Open { session, spare }) = &mut self.open else {
            return Err(refused("no decoder"));
        };
        let number = C::target(job);
        let surface = match self.held.get(&number) {
            // the first field of the frame is there
            Some(held) if Arc::ptr_eq(&held.session, session) => held.surface,
            _ => {
                let surface = spare.pop();
                surface.ok_or_else(|| refused("the stream needs too many surfaces"))?
            }
        };
        let held = Held {
            session: Arc::clone(session),
            surface,
        };
        self.held.insert(number, held);
        let find = |number: u32| {
            let held = self.held.get(&number)?;
            Arc::ptr_eq(&held.session, session).then_some(held.surface)
        };
        let mut submission = Submission::new(surface, format.size);
        C::describe(job, &find, &mut submission)?;
        session.decode(submission)
    }

    fn read(&mut self, shown: &ShownPicture) -> Result<Frame> {
        let Some(held) = self.held.get(&shown.surface) else {
            return Err(refused("a picture is shown that was not decoded"));
        };
        held.session.look(held.surface, &mut self.memory, |picture, is_whole| {
            let mut frame = picture.shown_part(shown)?;
            frame.damaged |= !is_whole;
            Ok(frame)
        })
    }

    fn release(&mut self, surface: u32) {
        let Some(held) = self.held.remove(&surface) else { return };
        if let Some(open) = &mut self.open
            && Arc::ptr_eq(&open.session, &held.session)
        {
            // NVDEC decodes in order, so a picture that still reads it comes before the next one in it
            open.spare.push(held.surface);
        }
    }
}
