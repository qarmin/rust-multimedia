//! Encoding with `VideoToolbox`. The system writes the headers and keeps the references; the quantiser of each picture is ours.

use std::{collections::VecDeque, sync::Arc};

use super::{compression::Compression, objects::Slot};
use crate::{
    decoders::common::error::Result,
    encoders::common::{Codec, EncoderConfig, Look, VideoEncoder},
    hw::{
        Ability,
        decoder::refused,
        encoder::{Engine, HardwareEncoder, Planned},
        guard::Guard,
        upload::Samples,
        written::{Headers, Kind, SMALLEST_SIDE},
    },
};

/// The system tells only by opening an encoder what it has.
pub(super) fn abilities() -> Vec<Ability> {
    const WIDTH: u32 = 1280;
    const HEIGHT: u32 = 720;
    const RATE: u32 = 30;
    let works = |&(kind, bit_depth): &(Kind, u8)| {
        let mut config = EncoderConfig::new(WIDTH, HEIGHT, RATE);
        config.bit_depth = bit_depth;
        Compression::open(kind, &config, Look::default()).is_ok()
    };
    Kind::STREAMS
        .into_iter()
        .filter(works)
        .map(|(kind, bit_depth)| Ability {
            codec: kind.video_codec(),
            bit_depth,
            largest: None,
        })
        .collect()
}

pub(super) fn open(codec: Codec, config: EncoderConfig, guard: Guard) -> Result<Box<dyn VideoEncoder + Send>> {
    let (width, height, bit_depth) = (config.width, config.height, config.bit_depth);
    let kind = Kind::of(codec).filter(|&kind| Kind::STREAMS.contains(&(kind, bit_depth)));
    let kind = kind.ok_or_else(|| refused(format_args!("no encoder for {codec} of {bit_depth} bits here")))?;
    if width % 2 != 0 || height % 2 != 0 || width.min(height) < SMALLEST_SIDE {
        return Err(refused(format_args!(
            "pictures of {width}x{height} are left to software"
        )));
    }
    let engine = VtEncoder {
        kind,
        config,
        compression: None,
        started: VecDeque::new(),
        headers: Headers::new(kind, config),
    };
    Ok(Box::new(HardwareEncoder::new(engine, config, guard)))
}

struct Started {
    slot: Arc<Slot>,
    is_key: bool,
    look: Look,
}

struct VtEncoder {
    kind: Kind,
    config: EncoderConfig,
    /// `None` until the first picture tells the colours, which belong to the headers of the stream.
    compression: Option<Compression>,
    started: VecDeque<Started>,
    headers: Headers,
}

impl Engine for VtEncoder {
    fn codec(&self) -> Codec {
        self.kind.codec()
    }

    /// The colours are in it since the first picture.
    fn codec_config(&self, _look: Look) -> Vec<u8> {
        self.headers.record().to_vec()
    }

    fn encode(&mut self, samples: Samples<'_>, picture: &Planned) -> Result<()> {
        let compression = match &mut self.compression {
            Some(compression) => compression,
            closed => closed.insert(Compression::open(self.kind, &self.config, picture.look)?),
        };
        self.started.push_back(Started {
            slot: compression.encode(samples, picture)?,
            is_key: picture.is_key(),
            look: picture.look,
        });
        Ok(())
    }

    fn read(&mut self) -> Result<Vec<u8>> {
        let started = self.started.pop_front();
        let (Some(started), Some(compression)) = (started, &mut self.compression) else {
            return Err(refused("no picture is encoded"));
        };
        let picture = compression.read(&started.slot)?;
        if started.is_key && !self.kind.is_key(&picture) {
            return Err(refused("the encoder made no key picture where one was wanted"));
        }
        self.headers.packet(&picture, &[], started.look)
    }
}
