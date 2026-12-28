//! `VideoToolbox` of macOS. For decoding it reads whole pictures with their parameter sets and keeps the references itself, so
//! the parser only says which units make a picture and when it is shown.

mod compression;
mod encode;
mod ffi;
mod objects;
mod session;

use std::{collections::BTreeMap, marker::PhantomData, sync::Arc};

use self::{
    objects::Slot,
    session::{Session, is_supported, read},
};
use crate::{
    decoders::{
        common::{
            VideoDecoder,
            accelerated::{PicturePlanner, ShownPicture},
            error::Result,
            limits::Limits,
            media::{Frame, VideoCodec},
        },
        h264::H264Planner,
        hevc::HevcPlanner,
    },
    encoders::common::{Codec, EncoderConfig, VideoEncoder},
    hw::{
        Ability, Device,
        decoder::{Engine, HardwareDecoder, refused},
        frames::Format,
        guard::Guard,
        sets::{Family, SetsInUse, SetsPlanner, WithSets},
        streams::{format_of_h264, format_of_hevc},
        units::push_with_length,
    },
};

/// The system chooses the device.
const DEVICE: &str = "videotoolbox";

const CODECS: [(VideoCodec, Family, &[u8]); 2] = [
    (VideoCodec::H264, Family::H264, &[8]),
    (VideoCodec::Hevc, Family::Hevc, &[8, 10]),
];

pub(crate) fn devices() -> Result<Vec<Device>> {
    let mut decodes = Vec::new();
    for (codec, family, depths) in CODECS {
        if is_supported(family) {
            decodes.extend(depths.iter().map(|&bit_depth| Ability {
                codec,
                bit_depth,
                largest: None,
            }));
        }
    }
    let encodes = encode::abilities();
    if decodes.is_empty() && encodes.is_empty() {
        return Err(refused("VideoToolbox does nothing in hardware"));
    }
    Ok(vec![Device {
        name: DEVICE.to_owned(),
        driver: "VideoToolbox".to_owned(),
        decodes,
        encodes,
    }])
}

fn check_device(device: Option<&str>) -> Result<()> {
    match device {
        Some(device) if device != DEVICE => Err(refused(format_args!("{device} is no device of VideoToolbox"))),
        _ => Ok(()),
    }
}

pub(crate) fn open_decoder(
    codec: VideoCodec,
    config: &[u8],
    limits: Limits,
    device: Option<&str>,
    guard: Guard,
) -> Result<Box<dyn VideoDecoder + Send>> {
    check_device(device)?;
    let known = CODECS.into_iter().find(|&(known, ..)| known == codec);
    let (_, family, _) = known.ok_or_else(|| refused(format_args!("{codec} is not decoded with VideoToolbox here")))?;
    if !is_supported(family) {
        return Err(refused(format_args!("no decoder for {codec}")));
    }
    match family {
        Family::H264 => decoder::<H264, _>(H264Planner::new(config, limits)?, config, guard),
        Family::Hevc => decoder::<Hevc, _>(HevcPlanner::new(config, limits)?, config, guard),
    }
}

fn decoder<C: PictureCodec + 'static, P: PicturePlanner<Job = C::Job> + Send + 'static>(
    planner: P,
    config: &[u8],
    guard: Guard,
) -> Result<Box<dyn VideoDecoder + Send>> {
    let planner = SetsPlanner::new(planner, C::FAMILY, config)?;
    let engine = VtEngine::<C> {
        open: None,
        pictures: BTreeMap::new(),
        memory: Vec::new(),
        codec: PhantomData,
    };
    Ok(Box::new(HardwareDecoder::new(planner, engine, guard)))
}

pub(crate) fn open_encoder(
    codec: Codec,
    config: EncoderConfig,
    device: Option<&str>,
    guard: Guard,
) -> Result<Box<dyn VideoEncoder + Send>> {
    check_device(device)?;
    encode::open(codec, config, guard)
}

/// What the parser of a codec tells about a picture.
trait PictureCodec {
    const FAMILY: Family;
    type Job;

    /// Refuses what the driver would not decode as one picture.
    fn format(job: &Self::Job) -> Result<Format>;

    /// Whether the picture needs nothing from before it.
    fn starts_anew(job: &Self::Job) -> bool;

    fn surface(job: &Self::Job) -> u32;

    fn units(job: &Self::Job) -> impl Iterator<Item = &[u8]>;
}

struct H264;

impl PictureCodec for H264 {
    const FAMILY: Family = Family::H264;
    type Job = crate::decoders::h264::PictureJob;

    fn format(job: &Self::Job) -> Result<Format> {
        if job.field.is_some() {
            return Err(refused("both fields of a frame would have to come at once"));
        }
        format_of_h264(job)
    }

    fn starts_anew(job: &Self::Job) -> bool {
        job.is_idr
    }

    fn surface(job: &Self::Job) -> u32 {
        job.surface
    }

    fn units(job: &Self::Job) -> impl Iterator<Item = &[u8]> {
        job.slices.iter().map(|slice| slice.unit.as_slice())
    }
}

struct Hevc;

impl PictureCodec for Hevc {
    const FAMILY: Family = Family::Hevc;
    type Job = crate::decoders::hevc::PictureJob;

    fn format(job: &Self::Job) -> Result<Format> {
        format_of_hevc(job)
    }

    fn starts_anew(job: &Self::Job) -> bool {
        job.is_random_access
    }

    fn surface(job: &Self::Job) -> u32 {
        job.surface
    }

    fn units(job: &Self::Job) -> impl Iterator<Item = &[u8]> {
        job.segments.iter().map(|segment| segment.unit.as_slice())
    }
}

struct Open {
    session: Session,
    sets: SetsInUse,
}

struct VtEngine<C> {
    open: Option<Open>,
    /// By the numbers of the parser. They live longer than the session that made them.
    pictures: BTreeMap<u32, Arc<Slot>>,
    memory: Vec<u8>,
    codec: PhantomData<fn(C)>,
}

impl<C: PictureCodec> Engine<WithSets<C::Job>> for VtEngine<C> {
    fn decode(&mut self, WithSets { job, sets }: &WithSets<C::Job>) -> Result<()> {
        let format = C::format(job)?;
        let is_open = self.open.as_ref().is_some_and(|open| open.sets == *sets);
        if !is_open {
            if self.open.is_some() && !C::starts_anew(job) {
                return Err(refused("the parameter sets change between key pictures"));
            }
            self.open = Some(Open {
                session: Session::open(C::FAMILY, sets, format)?,
                sets: Arc::clone(sets),
            });
        }
        let Some(open) = &mut self.open else {
            return Err(refused("no decoder"));
        };
        let mut units = Vec::new();
        for unit in C::units(job) {
            push_with_length(&mut units, unit);
        }
        let slot = open.session.decode(&units)?;
        self.pictures.insert(C::surface(job), slot);
        Ok(())
    }

    fn read(&mut self, shown: &ShownPicture) -> Result<Frame> {
        let slot = self.pictures.get(&shown.surface);
        let slot = slot.ok_or_else(|| refused("a picture is shown that was not decoded"))?;
        read(slot, shown, &mut self.memory)
    }

    fn release(&mut self, surface: u32) {
        self.pictures.remove(&surface);
    }
}
