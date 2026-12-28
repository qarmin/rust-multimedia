//! A look at what a driver wrote before anybody relies on it.

use crate::{
    decoders::{
        common::{
            VideoDecoder,
            error::Result,
            limits::Limits,
            media::{Frame, Packet},
        },
        h264::H264Decoder,
        hevc::HevcDecoder,
    },
    encoders::common::{Codec, EncoderConfig, Look},
    hw::decoder::refused,
};

/// Drivers may leave out settings without a word, so our own decoder looks at the first picture, while software can still
/// take over. Other codecs than H.264 and HEVC are not looked at.
pub(crate) fn check_first(
    codec: Codec,
    config: &EncoderConfig,
    record: &[u8],
    packet: &[u8],
    look: Look,
) -> Result<()> {
    let frame = match codec {
        Codec::H264 => first_frame(H264Decoder::new(record, Limits::default())?, packet),
        Codec::Hevc => first_frame(HevcDecoder::new(record, Limits::default())?, packet),
        _ => return Ok(()),
    }?;
    if (frame.width, frame.height) != (config.width, config.height) {
        return Err(refused(format_args!(
            "the driver wrote pictures of {}x{} instead of {}x{}",
            frame.width, frame.height, config.width, config.height
        )));
    }
    if frame.damaged || frame.bit_depth != config.bit_depth {
        return Err(refused(
            "the driver wrote a picture that is damaged or of another depth",
        ));
    }
    if frame.color.full_range != look.full_range {
        return Err(refused("the driver does not tell the range of the samples"));
    }
    Ok(())
}

fn first_frame(mut decoder: impl VideoDecoder, data: &[u8]) -> Result<Frame> {
    let packet = Packet {
        track: 0,
        offset: 0,
        pts: None,
        dts: None,
        key: true,
        new_config: None,
        data: data.into(),
    };
    decoder.send(&packet).and_then(|()| decoder.flush()).map_err(refused)?;
    decoder.receive().ok_or_else(|| refused("the driver wrote no picture"))
}
