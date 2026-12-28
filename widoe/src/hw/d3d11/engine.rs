//! Surfaces and decoders of one stream, whatever its codec is.

use std::{collections::BTreeMap, marker::PhantomData, sync::Arc};

use super::{device::Device, session::Session};
use crate::{
    decoders::common::{accelerated::ShownPicture, error::Result, media::Frame},
    hw::{
        decoder::{Engine, refused},
        dxva::PictureCodec,
    },
};

struct Open {
    session: Arc<Session>,
    /// Surfaces that hold nothing.
    spare: Vec<u8>,
}

/// A surface that a picture was decoded into. Its session lives as long, as later pictures may be shown while a new session
/// decodes already.
struct Held {
    session: Arc<Session>,
    surface: u8,
}

pub(super) struct DxEngine<C> {
    device: Arc<Device>,
    open: Option<Open>,
    held: BTreeMap<u32, Held>,
    /// Number of the last picture for the reports of the driver.
    report: u32,
    codec: PhantomData<fn(C)>,
}

impl<C> DxEngine<C> {
    pub(super) const fn new(device: Arc<Device>) -> Self {
        Self {
            device,
            open: None,
            held: BTreeMap::new(),
            report: 0,
            codec: PhantomData,
        }
    }
}

impl<C: PictureCodec> Engine<C::Job> for DxEngine<C> {
    fn decode(&mut self, job: &C::Job) -> Result<()> {
        let format = C::format(job)?;
        match &self.open {
            Some(open) if open.session.format == format => {}
            Some(_) if !C::starts_anew(job) => return Err(refused("the format changes between key pictures")),
            _ => {
                let session = Session::open(Arc::clone(&self.device), format)?;
                self.open = Some(Open {
                    spare: (0..session.surfaces() as u8).rev().collect(),
                    session: Arc::new(session),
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
        self.report = self.report.wrapping_add(1).max(1);
        let submission = C::describe(job, &find, self.report)?;
        session.decode(surface, &submission)
    }

    fn read(&mut self, shown: &ShownPicture) -> Result<Frame> {
        let Some(held) = self.held.get(&shown.surface) else {
            return Err(refused("a picture is shown that was not decoded"));
        };
        held.session.read(held.surface, shown)
    }

    fn release(&mut self, surface: u32) {
        let Some(held) = self.held.remove(&surface) else { return };
        if let Some(open) = &mut self.open
            && Arc::ptr_eq(&open.session, &held.session)
        {
            // the driver decodes in order, so a picture that still reads it comes before the next one in it
            open.spare.push(held.surface);
        }
    }
}
