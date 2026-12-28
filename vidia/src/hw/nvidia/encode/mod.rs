//! Encoding with NVENC: the driver writes all headers, and those of the stream become the record of the container.
//!
//! The quantiser is told for every picture (`NV_ENC_PARAMS_RC_CONSTQP`), as it is with VA-API.

mod library;
mod session;
mod settings;

use std::collections::VecDeque;

use self::{
    session::Session,
    settings::{Kind, Parameters, preset_of},
};
use super::{
    cuda::Device,
    ffi::{
        NV_ENC_CAPS_HEIGHT_MAX, NV_ENC_CAPS_HEIGHT_MIN, NV_ENC_CAPS_SUPPORT_10BIT_ENCODE, NV_ENC_CAPS_WIDTH_MAX,
        NV_ENC_CAPS_WIDTH_MIN,
    },
    find_device,
};
use crate::{
    decoders::common::error::Result,
    encoders::common::{Codec, EncoderConfig, Look, VideoEncoder},
    hw::{
        Ability,
        decoder::refused,
        encoder::{Engine, HardwareEncoder, IN_FLIGHT, Planned},
        frames::Format,
        guard::Guard,
        upload::Samples,
    },
};

/// Of a session that only answers questions.
const NO_SIZE: (u32, u32) = (0, 0);

fn takes(session: &Session, kind: Kind, bit_depth: u8) -> Result<bool> {
    Ok(kind.bit_depths().contains(&bit_depth)
        && session.has(kind)?
        && (bit_depth == 8 || session.ability(kind, NV_ENC_CAPS_SUPPORT_10BIT_ENCODE)? != 0))
}

pub(super) fn abilities(device: &Device) -> Result<Vec<Ability>> {
    let session = Session::open(device, Format::Nv12, NO_SIZE)?;
    let mut abilities = Vec::new();
    for kind in Kind::ALL {
        for &bit_depth in kind.bit_depths() {
            if takes(&session, kind, bit_depth)? {
                abilities.push(Ability {
                    codec: kind.video_codec(),
                    bit_depth,
                    largest: Some((
                        session.ability(kind, NV_ENC_CAPS_WIDTH_MAX)?,
                        session.ability(kind, NV_ENC_CAPS_HEIGHT_MAX)?,
                    )),
                });
            }
        }
    }
    Ok(abilities)
}

/// Opens the device asked for, or the first one that has an encoder for such a stream.
pub(crate) fn open(
    codec: Codec,
    config: EncoderConfig,
    device: Option<&str>,
    guard: Guard,
) -> Result<Box<dyn VideoEncoder + Send>> {
    let (width, height, bit_depth) = (config.width, config.height, config.bit_depth);
    let what = format!("an encoder for {codec} of {bit_depth} bits");
    let kind = Kind::of(codec).filter(|kind| kind.bit_depths().contains(&bit_depth));
    let kind = kind.ok_or_else(|| refused(format_args!("NVENC is not used as {what}")))?;
    let format = Format::of_depth(bit_depth)?;
    if width % 2 != 0 || height % 2 != 0 {
        return Err(refused(format_args!("NVENC and pictures of {width}x{height}")));
    }
    let device = find_device(device, &what, |device| {
        takes(&Session::open(device, format, NO_SIZE)?, kind, bit_depth)
    })?;
    let session = Session::open(&device, format, (width, height))?;
    let widths = session.ability(kind, NV_ENC_CAPS_WIDTH_MIN)?..=session.ability(kind, NV_ENC_CAPS_WIDTH_MAX)?;
    let heights = session.ability(kind, NV_ENC_CAPS_HEIGHT_MIN)?..=session.ability(kind, NV_ENC_CAPS_HEIGHT_MAX)?;
    if !widths.contains(&width) || !heights.contains(&height) {
        let name = device.name();
        return Err(refused(format_args!("{name} encodes no pictures of {width}x{height}")));
    }
    let engine = NvEncoder {
        kind,
        config,
        session,
        parameters: None,
        record: Vec::new(),
        waiting: VecDeque::new(),
    };
    Ok(Box::new(HardwareEncoder::new(engine, config, guard)))
}

struct NvEncoder {
    kind: Kind,
    config: EncoderConfig,
    session: Session,
    /// `None` until the first picture tells the colours, which belong to the headers of the stream.
    parameters: Option<Parameters>,
    record: Vec<u8>,
    /// Slots of the pictures that were not read, the oldest first.
    waiting: VecDeque<usize>,
}

impl NvEncoder {
    fn begin(&mut self, look: Look, quantiser: u32) -> Result<()> {
        let preset = self.session.preset(self.kind, preset_of(self.config.speed))?;
        let mut parameters = Parameters::new(self.kind, &self.config, look, preset);
        for is_key in [true, false] {
            parameters.set_quantiser(is_key, quantiser);
        }
        self.session.begin(&mut parameters, IN_FLIGHT)?;
        self.record = self.kind.record(&self.session.headers()?, self.config.bit_depth)?;
        self.parameters = Some(parameters);
        Ok(())
    }
}

impl Engine for NvEncoder {
    fn codec(&self) -> Codec {
        self.kind.codec()
    }

    /// The colours are in it since the first picture.
    fn codec_config(&self, _look: Look) -> Vec<u8> {
        self.record.clone()
    }

    fn encode(&mut self, samples: Samples<'_>, picture: &Planned) -> Result<()> {
        let quantiser = self.kind.quantiser(picture.qp);
        if let Some(parameters) = &mut self.parameters {
            if parameters.set_quantiser(picture.is_key(), quantiser) {
                self.session.change(parameters)?;
            }
        } else {
            self.begin(picture.look, quantiser)?;
        }
        let slot = (picture.number % IN_FLIGHT as u64) as usize;
        self.session.fill(slot, |target| target.fill(samples))?;
        self.session.encode(slot, picture.number, picture.is_key())?;
        self.waiting.push_back(slot);
        Ok(())
    }

    fn read(&mut self) -> Result<Vec<u8>> {
        let slot = self
            .waiting
            .pop_front()
            .ok_or_else(|| refused("no picture is encoded"))?;
        self.kind.packet(&self.session.read(slot)?)
    }
}
