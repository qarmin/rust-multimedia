//! Encoding with VA-API: one stream with its surfaces and buffers, whatever its codec is.
//!
//! The quantiser is told for every picture (`VA_RC_CQP`), because the controllers of bit rate differ from driver to driver.

mod av1;
mod h264;
mod hevc;

use std::{collections::VecDeque, sync::Arc};

use self::{av1::Av1, h264::H264, hevc::Hevc};
use super::{
    display::{Commands, Context, Display},
    engine::surface_format,
    ffi::{
        VA_RC_CQP, VABufferID, VAConfigAttrib, VAConfigAttribEncPackedHeaders, VAConfigAttribEncQualityRange,
        VAConfigAttribRateControl, VAConfigAttribType, VAEntrypoint, VAEntrypointEncSlice, VAEntrypointEncSliceLP,
        VAProfile, VAProfileAV1Profile0, VAProfileH264ConstrainedBaseline, VAProfileH264High, VAProfileHEVCMain,
        VAProfileHEVCMain10, VASurfaceID,
    },
    find_display,
};
use crate::{
    decoders::common::{error::Result, media::VideoCodec},
    encoders::common::{Codec, EncoderConfig, Look, Speed, VideoEncoder},
    hw::{
        Ability,
        decoder::refused,
        encoder::{Engine, HardwareEncoder, IN_FLIGHT, Planned},
        first_picture::check_first,
        frames::Format,
        guard::Guard,
        upload::Samples,
    },
};

/// One is written while the one before it is the reference; no other is reused while a picture is encoded that reads it.
const RECONSTRUCTED: usize = IN_FLIGHT + 1;
/// Drivers have different smallest sizes, and small pictures are encoded fast without them.
const SMALLEST_SIDE: u32 = 128;
/// No level of the codecs allows more.
const LARGEST_SIDE: u32 = 8192;
/// Room for headers besides the samples as they are.
const HEADER_ROOM: u32 = 1 << 16;

/// Engines that encode, the one with lower power first: it also works where the other one was left out.
const ENTRYPOINTS: [VAEntrypoint; 2] = [VAEntrypointEncSliceLP, VAEntrypointEncSlice];

const CODECS: [(VideoCodec, u8, VAProfile); 4] = [
    (VideoCodec::H264, 8, VAProfileH264High),
    (VideoCodec::Hevc, 8, VAProfileHEVCMain),
    (VideoCodec::Hevc, 10, VAProfileHEVCMain10),
    (VideoCodec::Av1, 8, VAProfileAV1Profile0),
];

/// Where a picture and everything about it lies.
struct Places {
    reconstructed: VASurfaceID,
    /// The picture before, unless this one is a key picture.
    reference: Option<VASurfaceID>,
    coded: VABufferID,
}

/// How the pictures of a codec are described to the driver.
trait StreamCodec: Sized {
    const CODEC: Codec;

    /// `ability` tells what the driver says of its profile.
    fn new(config: &EncoderConfig, ability: &dyn Fn(VAConfigAttribType) -> Option<u32>) -> Result<Self>;

    /// Of the pictures with everything that whole blocks cover.
    fn coded_size(&self) -> (u32, u32);

    /// Headers that [`describe`](Self::describe) writes itself, `VA_ENC_PACKED_HEADER_...`.
    fn own_headers(&self) -> u32;

    fn describe(&self, picture: &Planned, places: &Places, commands: &mut Commands<'_>) -> Result<()>;

    fn codec_config(&self, look: Look) -> Vec<u8>;

    /// Turns what the driver wrote into a packet. Parameter sets of the driver are left out, as those of
    /// [`codec_config`](Self::codec_config) take their place.
    fn packet(&self, stream: &[u8]) -> Result<Vec<u8>>;
}

struct VaEncoder<C> {
    codec: C,
    format: Format,
    size: (u32, u32),
    display: Arc<Display>,
    context: Option<Context>,
    /// One for each picture in flight, as are the buffers.
    inputs: Vec<VASurfaceID>,
    coded: Vec<VABufferID>,
    coded_size: u32,
    /// See [`effort`].
    effort: Option<u32>,
    reconstructed: Vec<VASurfaceID>,
    /// Places of the pictures that were not read, the oldest first.
    waiting: VecDeque<usize>,
    config: EncoderConfig,
    /// Of the first picture until it is read.
    unchecked: Option<Look>,
}

fn entrypoint_of(display: &Display, profile: VAProfile, format: Format) -> Option<VAEntrypoint> {
    ENTRYPOINTS.into_iter().find(|&entrypoint| {
        let rates = || display.attribute(profile, entrypoint, VAConfigAttribRateControl);
        display.has(profile, entrypoint)
            && display.limits(profile, entrypoint).surface_formats & surface_format(format) != 0
            && rates().is_some_and(|rates| rates & VA_RC_CQP != 0)
    })
}

pub(super) fn abilities(display: &Display) -> Vec<Ability> {
    let ability = |(codec, bit_depth, profile): (VideoCodec, u8, VAProfile)| {
        let entrypoint = entrypoint_of(display, profile, Format::of_depth(bit_depth).ok()?)?;
        Some(Ability {
            codec,
            bit_depth,
            largest: display.limits(profile, entrypoint).largest,
        })
    };
    CODECS.into_iter().filter_map(ability).collect()
}

/// Opens the device asked for, or the first one that has an encoder for such a stream.
pub(crate) fn open(
    codec: Codec,
    config: EncoderConfig,
    device: Option<&str>,
    guard: Guard,
) -> Result<Box<dyn VideoEncoder + Send>> {
    let format = Format::of_depth(config.bit_depth)?;
    let profile = match (codec, format) {
        (Codec::H264, Format::Nv12) if config.for_old_players => VAProfileH264ConstrainedBaseline,
        (Codec::H264, Format::Nv12) => VAProfileH264High,
        (Codec::Hevc, Format::Nv12) => VAProfileHEVCMain,
        (Codec::Hevc, Format::P010) => VAProfileHEVCMain10,
        (Codec::Av1, Format::Nv12) => VAProfileAV1Profile0,
        _ => {
            let depth = config.bit_depth;
            return Err(refused(format_args!("no encoder for {codec} of {depth} bits here")));
        }
    };
    let what = format!("an encoder for {codec} of {} bits", config.bit_depth);
    let display = find_display(device, &what, |display| {
        entrypoint_of(display, profile, format).is_some()
    })?;
    match codec {
        Codec::H264 => encoder::<H264>(display, profile, format, config, guard),
        Codec::Hevc => encoder::<Hevc>(display, profile, format, config, guard),
        _ => encoder::<Av1>(display, profile, format, config, guard),
    }
}

fn encoder<C: StreamCodec + Send + 'static>(
    display: Arc<Display>,
    profile: VAProfile,
    format: Format,
    config: EncoderConfig,
    guard: Guard,
) -> Result<Box<dyn VideoEncoder + Send>> {
    let engine = VaEncoder::<C>::open(display, profile, format, &config)?;
    Ok(Box::new(HardwareEncoder::new(engine, config, guard)))
}

/// `quality_level` of the driver, which knows as many as it says: from 1 for the best files to the highest for the least
/// time. `None` when there is nothing to choose.
fn effort(speed: Speed, levels: u32) -> Option<u32> {
    (levels > 1).then_some(match speed {
        Speed::Slow => 1,
        Speed::Balanced => levels.div_ceil(2),
        Speed::Fast => levels,
    })
}

fn missing() -> crate::decoders::common::error::Error {
    refused("a surface or a buffer is missing")
}

impl<C: StreamCodec> VaEncoder<C> {
    fn open(display: Arc<Display>, profile: VAProfile, format: Format, config: &EncoderConfig) -> Result<Self> {
        let entrypoint = entrypoint_of(&display, profile, format).ok_or_else(|| refused("no encoder"))?;
        let (width, height) = (config.width, config.height);
        let (widest, highest) = display
            .limits(profile, entrypoint)
            .largest
            .unwrap_or((LARGEST_SIDE, LARGEST_SIDE));
        let fits = |side: u32, largest: u32| (SMALLEST_SIDE..=largest.min(LARGEST_SIDE)).contains(&side);
        if !fits(width, widest) || !fits(height, highest) {
            return Err(refused(format_args!(
                "{} encodes no pictures of {width}x{height}",
                display.driver()
            )));
        }
        let codec = C::new(config, &|kind| display.attribute(profile, entrypoint, kind))?;
        let size = codec.coded_size();
        let samples = size.0 * size.1 * 3 / 2;
        let levels = display.attribute(profile, entrypoint, VAConfigAttribEncQualityRange);
        let mut encoder = Self {
            format,
            size,
            display,
            context: None,
            inputs: Vec::new(),
            coded: Vec::new(),
            coded_size: HEADER_ROOM
                + match format {
                    Format::Nv12 => samples,
                    Format::P010 => samples * 2,
                },
            effort: levels.and_then(|levels| effort(config.speed, levels)),
            reconstructed: Vec::new(),
            waiting: VecDeque::new(),
            config: *config,
            unchecked: None,
            codec,
        };
        // from here on whatever was made goes with the encoder
        encoder.allocate(profile, entrypoint)?;
        Ok(encoder)
    }

    fn allocate(&mut self, profile: VAProfile, entrypoint: VAEntrypoint) -> Result<()> {
        let kind = surface_format(self.format);
        self.inputs = self.display.create_surfaces(kind, self.size, IN_FLIGHT)?;
        self.reconstructed = self.display.create_surfaces(kind, self.size, RECONSTRUCTED)?;
        let mut settings = vec![VAConfigAttrib {
            type_: VAConfigAttribRateControl,
            value: VA_RC_CQP,
        }];
        let own_headers = self.codec.own_headers();
        if own_headers != 0 {
            settings.push(VAConfigAttrib {
                type_: VAConfigAttribEncPackedHeaders,
                value: own_headers,
            });
        }
        let mut surfaces = [self.inputs.as_slice(), &self.reconstructed].concat();
        let context =
            self.display
                .create_context(profile, entrypoint, kind, self.size, true, &settings, &mut surfaces)?;
        self.context = Some(context);
        for _ in 0..IN_FLIGHT {
            self.coded
                .push(self.display.create_coded_buffer(context, self.coded_size)?);
        }
        Ok(())
    }

    fn reconstructed(&self, number: u64) -> Result<VASurfaceID> {
        let place = (number % RECONSTRUCTED as u64) as usize;
        self.reconstructed.get(place).copied().ok_or_else(missing)
    }

    /// Input and output of a picture in flight.
    fn slot(&self, slot: usize) -> Result<(VASurfaceID, VABufferID)> {
        let places = self.inputs.get(slot).copied().zip(self.coded.get(slot).copied());
        places.ok_or_else(missing)
    }
}

impl<C: StreamCodec> Engine for VaEncoder<C> {
    fn codec(&self) -> Codec {
        C::CODEC
    }

    fn codec_config(&self, look: Look) -> Vec<u8> {
        self.codec.codec_config(look)
    }

    fn encode(&mut self, samples: Samples<'_>, picture: &Planned) -> Result<()> {
        let slot = (picture.number % IN_FLIGHT as u64) as usize;
        let (input, coded) = self.slot(slot)?;
        let context = self.context.ok_or_else(missing)?;
        self.display
            .fill_surface(input, self.size, self.format, |target| target.fill(samples))?;
        let reference = match picture.number.checked_sub(1) {
            Some(before) if !picture.is_key() => Some(self.reconstructed(before)?),
            _ => None,
        };
        let places = Places {
            reconstructed: self.reconstructed(picture.number)?,
            reference,
            coded,
        };
        let mut commands = self.display.picture(context);
        self.codec.describe(picture, &places, &mut commands)?;
        if let Some(effort) = self.effort.filter(|_| picture.is_key()) {
            commands.add_effort(effort)?;
        }
        commands.run(input)?;
        if picture.number == 0 {
            self.unchecked = Some(picture.look);
        }
        self.waiting.push_back(slot);
        Ok(())
    }

    fn read(&mut self) -> Result<Vec<u8>> {
        let slot = self.waiting.pop_front().ok_or_else(missing)?;
        let (input, coded) = self.slot(slot)?;
        self.display.wait(input)?;
        let packet = self.codec.packet(&self.display.coded_bytes(coded, self.coded_size)?)?;
        if let Some(look) = self.unchecked.take() {
            check_first(C::CODEC, &self.config, &self.codec_config(look), &packet, look)?;
        }
        Ok(packet)
    }
}

impl<C> Drop for VaEncoder<C> {
    fn drop(&mut self) {
        for &input in &self.inputs {
            // nothing may go while the driver works with it, and nobody is left to hear of a failure
            let _ = self.display.wait(input);
        }
        for &buffer in &self.coded {
            self.display.destroy_buffer(buffer);
        }
        if let Some(context) = self.context {
            self.display.destroy_context(context);
        }
        self.display.destroy_surfaces(&mut self.inputs);
        self.display.destroy_surfaces(&mut self.reconstructed);
    }
}

/// `video_signal_type_present_flag` and what depends on it, the same in both codecs (E.1.1 of H.264, E.2.1 of HEVC).
fn write_colors(bits: &mut crate::hw::units::BitWriter, look: Look) {
    const VIDEO_FORMAT_UNSPECIFIED: u32 = 5;
    let tells_signal = look.full_range || look.color_codes.is_some();
    bits.flag(tells_signal);
    if tells_signal {
        bits.put(VIDEO_FORMAT_UNSPECIFIED, 3);
        bits.flag(look.full_range);
        bits.flag(look.color_codes.is_some());
        for code in look.color_codes.into_iter().flatten() {
            bits.put(code, 8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn effort_spans_the_levels_of_the_driver() {
        assert_eq!(Speed::ALL.map(|speed| effort(speed, 7)), [Some(7), Some(4), Some(1)]);
        assert_eq!(Speed::ALL.map(|speed| effort(speed, 2)), [Some(2), Some(1), Some(1)]);
        assert_eq!(effort(Speed::Slow, 1), None);
        assert_eq!(effort(Speed::Slow, 0), None);
    }
}
