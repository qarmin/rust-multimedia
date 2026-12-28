//! Surfaces and contexts of one stream, whatever its codec is.

use std::{collections::BTreeMap, marker::PhantomData, sync::Arc};

use super::{
    display::{Commands, Context, Display},
    ffi::{VA_RT_FORMAT_YUV420, VA_RT_FORMAT_YUV420_10, VAEntrypointVLD, VAProfile, VASurfaceID},
};
use crate::{
    decoders::common::{accelerated::ShownPicture, error::Result, media::Frame},
    hw::{
        decoder::{Engine, refused},
        frames::Format,
    },
};

/// Far more than a stream needs that keeps to the limits of its codec.
const MOST_SURFACES: usize = 64;

/// What a stream asks of a context. A new one is made when it changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct StreamFormat {
    /// Those that cover the stream, the narrowest one first.
    pub(super) profiles: &'static [VAProfile],
    /// Of the coded picture.
    pub(super) size: (u32, u32),
    pub(super) format: Format,
    pub(super) is_progressive: bool,
    /// Made at the beginning; more follow when they do not suffice.
    pub(super) surfaces: usize,
}

/// How the pictures of a codec are described to the driver.
pub(super) trait PictureCodec {
    type Job;

    /// Refuses what the interface cannot tell the driver.
    fn format(job: &Self::Job) -> Result<StreamFormat>;

    /// Whether the picture needs nothing from before it, neither samples nor what the driver keeps in its context.
    fn starts_anew(job: &Self::Job) -> bool;

    /// The number of the surface that the picture is decoded into.
    fn target(job: &Self::Job) -> u32;

    /// `find` gives the surface of a number, `None` when no picture was decoded for it.
    fn describe(job: &Self::Job, find: &dyn Fn(u32) -> Option<VASurfaceID>, commands: &mut Commands<'_>) -> Result<()>;
}

pub(super) const fn surface_format(format: Format) -> u32 {
    match format {
        Format::Nv12 => VA_RT_FORMAT_YUV420,
        Format::P010 => VA_RT_FORMAT_YUV420_10,
    }
}

struct Session {
    format: StreamFormat,
    context: Context,
    /// Surfaces that hold nothing.
    spare: Vec<VASurfaceID>,
}

/// A surface that a picture was decoded into.
struct Held {
    surface: VASurfaceID,
    /// Which session made it.
    session: u64,
    size: (u32, u32),
    format: Format,
}

pub(super) struct VaEngine<C> {
    display: Arc<Display>,
    session: Option<Session>,
    /// Number of the session.
    sessions: u64,
    held: BTreeMap<u32, Held>,
    codec: PhantomData<fn(C)>,
}

impl<C> VaEngine<C> {
    pub(super) const fn new(display: Arc<Display>) -> Self {
        Self {
            display,
            session: None,
            sessions: 0,
            held: BTreeMap::new(),
            codec: PhantomData,
        }
    }

    /// What is held stays, as later pictures may refer to it or show it.
    fn end_session(&mut self) {
        for held in self.held.values() {
            // whoever shows the picture hears of the failure
            let _ = self.display.wait(held.surface);
        }
        if let Some(mut session) = self.session.take() {
            self.display.destroy_context(session.context);
            self.display.destroy_surfaces(&mut session.spare);
        }
    }

    fn begin_session(&mut self, format: StreamFormat) -> Result<()> {
        self.end_session();
        let profile = self.profile_for(&format)?;
        let kind = surface_format(format.format);
        let mut spare = self.display.create_surfaces(kind, format.size, format.surfaces)?;
        let context = self.display.create_context(
            profile,
            VAEntrypointVLD,
            kind,
            format.size,
            format.is_progressive,
            &[],
            &mut spare,
        );
        match context {
            Ok(context) => {
                self.session = Some(Session { format, context, spare });
                self.sessions += 1;
                Ok(())
            }
            Err(error) => {
                self.display.destroy_surfaces(&mut spare);
                Err(error)
            }
        }
    }

    fn profile_for(&self, format: &StreamFormat) -> Result<VAProfile> {
        let (width, height) = format.size;
        let fits = |&profile: &VAProfile| {
            if !self.display.has(profile, VAEntrypointVLD) {
                return false;
            }
            let limits = self.display.limits(profile, VAEntrypointVLD);
            let is_small = limits
                .largest
                .is_none_or(|(widest, highest)| width <= widest && height <= highest);
            is_small && limits.surface_formats & surface_format(format.format) != 0
        };
        format.profiles.iter().copied().find(fits).ok_or_else(|| {
            refused(format_args!(
                "{} takes no pictures of {width}x{height} of this profile",
                self.display.driver()
            ))
        })
    }

    /// The surface of a picture, a new one unless its first field is there already.
    fn surface_for(&mut self, number: u32) -> Result<VASurfaceID> {
        if let Some(held) = self.held.get(&number) {
            return Ok(held.surface);
        }
        let count = self.held.len();
        let Some(session) = &mut self.session else {
            return Err(refused("no context"));
        };
        let StreamFormat { size, format, .. } = session.format;
        let surface = match session.spare.pop() {
            Some(surface) => surface,
            None if count < MOST_SURFACES => {
                let more = self.display.create_surfaces(surface_format(format), size, 1)?;
                more.first().copied().ok_or_else(|| refused("no surface"))?
            }
            None => return Err(refused("the stream needs too many surfaces")),
        };
        let held = Held {
            surface,
            session: self.sessions,
            size,
            format,
        };
        self.held.insert(number, held);
        Ok(surface)
    }
}

impl<C: PictureCodec> Engine<C::Job> for VaEngine<C> {
    fn decode(&mut self, job: &C::Job) -> Result<()> {
        let format = C::format(job)?;
        match &self.session {
            Some(session) if session.format == format => {}
            Some(_) if !C::starts_anew(job) => return Err(refused("the format changes between key pictures")),
            _ => self.begin_session(format)?,
        }
        let target = self.surface_for(C::target(job))?;
        let Some(session) = &self.session else {
            return Err(refused("no context"));
        };
        let find = |number: u32| self.held.get(&number).map(|held| held.surface);
        let mut commands = self.display.picture(session.context);
        C::describe(job, &find, &mut commands)?;
        commands.run(target)
    }

    fn read(&mut self, shown: &ShownPicture) -> Result<Frame> {
        let Some(held) = self.held.get(&shown.surface) else {
            return Err(refused("a picture is shown that was not decoded"));
        };
        let is_whole = self.display.wait(held.surface)?;
        let frame = self.display.look(held.surface, held.size, held.format, |picture| {
            picture.shown_part(shown)
        });
        frame.map(|mut frame| {
            frame.damaged |= !is_whole;
            frame
        })
    }

    fn release(&mut self, surface: u32) {
        let Some(held) = self.held.remove(&surface) else { return };
        match &mut self.session {
            // the driver runs the pictures of a context in order, so one that still reads it comes first
            Some(session) if held.session == self.sessions => session.spare.push(held.surface),
            _ => self.display.destroy_surfaces(&mut [held.surface]),
        }
    }
}

impl<C> Drop for VaEngine<C> {
    fn drop(&mut self) {
        self.end_session();
        let mut surfaces: Vec<_> = self.held.values().map(|held| held.surface).collect();
        self.display.destroy_surfaces(&mut surfaces);
    }
}
