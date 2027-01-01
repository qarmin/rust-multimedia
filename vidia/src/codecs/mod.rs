//! Video decoders behind one push and pull interface.

#[cfg(any(
    feature = "flv",
    feature = "mpegts",
    feature = "mpegps",
    feature = "convert",
    all(
        feature = "repair",
        feature = "sound",
        feature = "mp4",
        any(
            feature = "h264",
            feature = "hevc",
            feature = "dnxhd",
            feature = "mjpeg",
            feature = "prores",
            feature = "h263",
            feature = "av1"
        )
    )
))]
pub(crate) mod aac;
#[cfg(feature = "av1")]
#[cfg_attr(
    not(feature = "convert"),
    expect(dead_code, reason = "cutting into other containers needs more of it")
)]
pub(crate) mod av1_sequence;
mod cycle;
pub(crate) mod h264_sequence;
#[cfg(feature = "hardware")]
pub mod hardware;
#[cfg_attr(
    not(feature = "convert"),
    expect(dead_code, reason = "cutting into other containers needs more of it")
)]
pub(crate) mod hevc_sequence;
#[cfg(feature = "convert")]
pub(crate) mod light;
#[cfg_attr(
    not(any(
        feature = "h264",
        feature = "hevc",
        feature = "mpeg2",
        feature = "mpeg4",
        feature = "vc1"
    )),
    expect(dead_code, reason = "only streams without a container need all of it")
)]
pub(crate) mod order;
pub(crate) mod parameters;
#[cfg_attr(
    not(any(
        feature = "h264",
        feature = "hevc",
        feature = "mpeg2",
        feature = "mpeg4",
        feature = "vc1"
    )),
    expect(dead_code, reason = "only streams without a container need all of it")
)]
pub(crate) mod rate;
#[cfg(feature = "transcode")]
pub(crate) mod registered;
#[cfg(any(feature = "edit", feature = "repair"))]
mod restart;
#[cfg(all(feature = "repair", feature = "mp4"))]
pub(crate) mod samples;
pub(crate) mod scanning;
mod segments;
pub(crate) mod sets;
#[cfg(any(feature = "check", feature = "convert", feature = "mpegts", feature = "mpegps"))]
pub(crate) mod sound;

use std::{
    borrow::Cow,
    panic::{AssertUnwindSafe, catch_unwind},
};

pub(crate) use order::{Order, Place};
#[cfg(any(feature = "edit", feature = "repair"))]
pub(crate) use restart::{Missing, Restart};
pub(crate) use segments::{Prelude, Segmenter};

#[cfg(feature = "av1")]
pub(crate) use crate::decoders::av1;
pub use crate::decoders::common::VideoDecoder;
#[cfg(any(feature = "h264", feature = "hevc"))]
use crate::decoders::common::nal;
pub(crate) use crate::decoders::common::{References, Shade, StandIn, searches::Searches};
#[cfg(feature = "dnxhd")]
use crate::decoders::dnxhd;
#[cfg(feature = "dv")]
use crate::decoders::dv;
#[cfg(feature = "ffv1")]
use crate::decoders::ffv1;
#[cfg(feature = "h264")]
use crate::decoders::h264;
#[cfg(feature = "hevc")]
use crate::decoders::hevc;
#[cfg(feature = "mjpeg")]
use crate::decoders::mjpeg;
#[cfg(feature = "mpeg2")]
use crate::decoders::mpeg2;
#[cfg(feature = "mpeg4")]
use crate::decoders::mpeg4;
#[cfg(feature = "prores")]
use crate::decoders::prores;
#[cfg(feature = "theora")]
use crate::decoders::theora;
#[cfg(feature = "vc1")]
use crate::decoders::vc1;
#[cfg(feature = "vp8")]
use crate::decoders::vp8;
#[cfg(feature = "vp9")]
use crate::decoders::vp9;
use crate::{
    decoders::common::{
        interrupt,
        links::{Follower, Need},
    },
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{Frame, Packet, Track, VideoCodec, VideoTrack},
};

type BoxedDecoder = Box<dyn VideoDecoder + Send>;

/// Creates the decoder of a video track. It stops in the middle of a picture with [`Error::Cancelled`] soon after
/// `cancel` was set.
pub fn open(track: &Track, limits: Limits, cancel: &Cancel) -> Result<BoxedDecoder> {
    let video = track
        .video()
        .ok_or_else(|| Error::Unsupported("decoding a track that is not video".to_owned()))?;
    let inner = open_unguarded(video, &track.codec_config, limits)?;
    Ok(Box::new(Guarded {
        inner: Some(inner),
        video: *video,
        config: track.codec_config.clone(),
        limits,
        threads: 1,
        only_checks: false,
        unknown: None,
        searches: None,
        joined_from: None,
        cancel: cancel.clone(),
    }))
}

fn open_unguarded(video: &VideoTrack, config: &[u8], limits: Limits) -> Result<BoxedDecoder> {
    match video.codec {
        #[cfg(feature = "h264")]
        VideoCodec::H264 => Ok(Box::new(h264::H264Decoder::new(config, limits)?)),
        #[cfg(feature = "hevc")]
        VideoCodec::Hevc => Ok(Box::new(hevc::HevcDecoder::new(config, limits)?)),
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => Ok(Box::new(av1::Av1Decoder::new(config, limits)?)),
        #[cfg(feature = "mjpeg")]
        VideoCodec::Mjpeg => Ok(Box::new(mjpeg::MjpegDecoder::new(video, limits))),
        #[cfg(feature = "mpeg2")]
        VideoCodec::Mpeg1 | VideoCodec::Mpeg2 => Ok(Box::new(mpeg2::Mpeg2Decoder::new(config, limits)?)),
        #[cfg(feature = "mpeg4")]
        VideoCodec::Mpeg4Part2 => Ok(Box::new(mpeg4::Mpeg4Decoder::new(
            config,
            (video.width, video.height),
            limits,
        )?)),
        #[cfg(feature = "h263")]
        VideoCodec::H263 => Ok(Box::new(mpeg4::H263Decoder::new(mpeg4::Dialect::Itu, limits))),
        #[cfg(feature = "h263")]
        VideoCodec::Sorenson => Ok(Box::new(mpeg4::H263Decoder::new(mpeg4::Dialect::Sorenson, limits))),
        #[cfg(feature = "msmpeg4")]
        codec if let Some(version) = mpeg4::Version::of(codec) => {
            Ok(Box::new(mpeg4::MicrosoftDecoder::new(version, video, config, limits)?))
        }
        #[cfg(feature = "vc1")]
        VideoCodec::Wmv3 | VideoCodec::Vc1 => Ok(Box::new(vc1::Vc1Decoder::new(video, config, limits)?)),
        #[cfg(feature = "theora")]
        VideoCodec::Theora => Ok(Box::new(theora::TheoraDecoder::new(config, limits)?)),
        #[cfg(feature = "theora")]
        VideoCodec::Vp3 => Ok(Box::new(theora::TheoraDecoder::vp3(video, limits)?)),
        #[cfg(feature = "ffv1")]
        VideoCodec::Ffv1 => Ok(Box::new(ffv1::Ffv1Decoder::new(video, config, limits)?)),
        #[cfg(feature = "dv")]
        VideoCodec::Dv => Ok(Box::new(dv::DvDecoder::new(limits))),
        #[cfg(feature = "dnxhd")]
        VideoCodec::Dnxhd => Ok(Box::new(dnxhd::DnxhdDecoder::new(limits))),
        #[cfg(feature = "prores")]
        VideoCodec::Prores => Ok(Box::new(prores::ProresDecoder::new(limits))),
        #[cfg(feature = "vp8")]
        VideoCodec::Vp8 => Ok(Box::new(vp8::Vp8Decoder::new(limits))),
        #[cfg(feature = "vp9")]
        VideoCodec::Vp9 => Ok(Box::new(vp9::Vp9Decoder::new(limits))),
        codec => {
            let _ = (config, limits);
            Err(Error::Unsupported(format!("video codec {codec}")))
        }
    }
}

/// Reads the references of pictures, for the codecs that tell them in their headers.
pub(crate) fn follower(track: &Track, limits: Limits) -> Option<Box<dyn Follower>> {
    let config = &track.codec_config;
    match track.video()?.codec {
        #[cfg(feature = "h264")]
        VideoCodec::H264 => Some(Box::new(h264::H264Follower::new(config, limits).ok()?)),
        #[cfg(feature = "hevc")]
        VideoCodec::Hevc => Some(Box::new(hevc::HevcFollower::new(config, limits).ok()?)),
        #[cfg(feature = "vp9")]
        VideoCodec::Vp9 => Some(Box::new(vp9::Vp9Follower::default())),
        #[cfg(feature = "av1")]
        VideoCodec::Av1 => Some(Box::new(av1::Av1Follower::new(config))),
        _ => {
            let _ = (config, limits);
            None
        }
    }
}

/// Whether a packet has a picture that is predicted from earlier ones, so that decoding cannot start there whatever the
/// container says. `None` when it does not tell.
pub(crate) fn is_predicted(track: &Track, packet: &Packet<'_>) -> Option<bool> {
    match track.video()?.codec {
        #[cfg(feature = "h264")]
        VideoCodec::H264 => {
            let framing = h264::framing(packet.new_config.as_ref().unwrap_or(&track.codec_config));
            let mut units = nal::NalUnits::new(&packet.data, framing, 0).flatten();
            units.find_map(|(_, unit)| h264::is_predicted(unit))
        }
        _ => {
            let _ = packet;
            None
        }
    }
}

/// How many pictures behind this one the first is that comes out right for those who start to decode here. More than zero
/// only where a few macroblocks of each picture are coded anew instead of key pictures.
pub(crate) fn pictures_until_recovery(track: &Track, packet: &Packet<'_>) -> u32 {
    match track.video().map(|video| video.codec) {
        #[cfg(feature = "h264")]
        Some(VideoCodec::H264) => {
            let framing = h264::framing(packet.new_config.as_ref().unwrap_or(&track.codec_config));
            let mut units = nal::NalUnits::new(&packet.data, framing, 0).flatten();
            let count = units.find_map(|(_, unit)| h264::pictures_until_recovery(unit));
            count.unwrap_or(0)
        }
        _ => {
            let _ = packet;
            0
        }
    }
}

/// Whether the data has the form of one access unit: NAL units of known types that fill it exactly, or for other codecs what
/// [`samples`] knows about them.
#[cfg(all(feature = "repair", feature = "mp4"))]
pub(crate) fn is_access_unit(codec: VideoCodec, config: &[u8], data: &[u8]) -> bool {
    match codec {
        #[cfg(feature = "h264")]
        VideoCodec::H264 => nal::is_access_unit(data, h264::framing(config), h264::role),
        #[cfg(feature = "hevc")]
        VideoCodec::Hevc => nal::is_access_unit(data, hevc::framing(config), hevc::role),
        _ => {
            let _ = config;
            samples::has_right_form(codec, data)
        }
    }
}

/// Arithmetic coders that read an erased part of the data as valid symbols and have no other check.
const fn may_hide_zeros(codec: VideoCodec) -> bool {
    matches!(codec, VideoCodec::Vp8 | VideoCodec::Vp9 | VideoCodec::Av1)
}

/// The data of a packet that was put together lies in several places of the file, of which only the first is known.
fn at_start(mut error: Error, start: u64) -> Error {
    if let Error::Malformed { offset, .. } | Error::Truncated { offset, .. } = &mut error {
        *offset = start.min(*offset);
    }
    error
}

/// Some encoders of H.264 do not tell that the last macroblocks are padding, only the container knows the real size.
fn without_padding(frame: Frame, video: &VideoTrack) -> Frame {
    const MACROBLOCK: u32 = 16;
    let is_padded = |coded: u32, real: u32| {
        coded.is_multiple_of(MACROBLOCK) && coded.checked_sub(real).is_some_and(|padding| padding < MACROBLOCK)
    };
    let is_whole = video.codec != VideoCodec::H264
        || !is_padded(frame.width, video.width)
        || !is_padded(frame.height, video.height);
    if is_whole {
        frame
    } else {
        frame.cropped(video.width, video.height)
    }
}

/// Turns a panic of a decoder into an error and starts a fresh decoder for the next packet.
struct Guarded {
    inner: Option<BoxedDecoder>,
    video: VideoTrack,
    config: Vec<u8>,
    limits: Limits,
    threads: usize,
    only_checks: bool,
    /// See [`VideoDecoder::shade_unknown`].
    unknown: Option<Shade>,
    /// See [`VideoDecoder::share_searches`].
    searches: Option<Searches>,
    /// Where the last packet begins when it was put together from several places.
    joined_from: Option<u64>,
    cancel: Cancel,
}

impl Guarded {
    fn run(&mut self, offset: u64, action: impl FnOnce(&mut BoxedDecoder) -> Result<()>) -> Result<()> {
        let mut inner = if let Some(inner) = self.inner.take() {
            inner
        } else {
            let mut fresh = open_unguarded(&self.video, &self.config, self.limits)?;
            fresh.set_threads(self.threads);
            if let Some(shade) = self.unknown {
                fresh.shade_unknown(shade);
            }
            if let Some(searches) = &self.searches {
                fresh.share_searches(searches);
            }
            if self.only_checks {
                fresh.only_check();
            }
            fresh
        };
        // The decoder is dropped after a panic, so its broken state is never seen.
        let result = interrupt::watching(&self.cancel, || {
            catch_unwind(AssertUnwindSafe(|| {
                let result = action(&mut inner);
                (inner, result)
            }))
        });
        // one that stopped halfway is of no use, and neither is what it says
        self.cancel.check()?;
        let (inner, result) = result.map_err(|_| Error::Internal {
            codec: self.video.codec,
            offset,
        })?;
        self.inner = Some(inner);
        result
    }

    fn placed(&self, error: Error) -> Error {
        match self.joined_from {
            Some(start) => at_start(error, start),
            None => error,
        }
    }
}

impl VideoDecoder for Guarded {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        self.send_needed(packet, &[])
    }

    fn send_needed(&mut self, packet: &Packet<'_>, needs: &[Need]) -> Result<()> {
        let result = self.run(packet.offset, |inner| inner.send_needed(packet, needs));
        self.joined_from = matches!(packet.data, Cow::Owned(_)).then_some(packet.offset);
        result.map_err(|error| self.placed(error))?;
        if may_hide_zeros(self.video.codec) && imagia::desync::erased_part(&packet.data).is_some() {
            return Err(Error::Malformed {
                what: "long run of zeros in compressed data",
                offset: packet.offset,
            });
        }
        Ok(())
    }

    fn receive(&mut self) -> Option<Frame> {
        let mut frame = self.inner.as_mut()?.receive()?;
        frame.color = frame.color.or(self.video.color);
        Some(without_padding(frame, &self.video))
    }

    fn skip(&mut self) -> bool {
        self.inner.as_mut().is_some_and(|inner| inner.skip())
    }

    fn only_check(&mut self) {
        self.only_checks = true;
        if let Some(inner) = &mut self.inner {
            inner.only_check();
        }
    }

    fn flush(&mut self) -> Result<()> {
        self.joined_from = None;
        self.run(0, |inner| inner.flush())
    }

    fn next_error(&mut self) -> Option<Error> {
        let error = self.inner.as_mut()?.next_error()?;
        Some(self.placed(error))
    }

    fn set_threads(&mut self, count: usize) {
        self.threads = count;
        if let Some(inner) = &mut self.inner {
            inner.set_threads(count);
        }
    }

    fn stand_in(&mut self, packet: &Packet<'_>) -> Option<StandIn> {
        let inner = self.inner.as_mut()?;
        let stand_in = || catch_unwind(AssertUnwindSafe(|| inner.stand_in(packet))).ok()?;
        interrupt::watching(&self.cancel, stand_in)
    }

    fn share_searches(&mut self, searches: &Searches) {
        self.searches = Some(searches.clone());
        if let Some(inner) = &mut self.inner {
            inner.share_searches(searches);
        }
    }

    fn unknown_share(&self) -> Option<f64> {
        self.inner.as_ref()?.unknown_share()
    }

    fn hidden(&self, data: &[u8]) -> Option<Vec<u8>> {
        self.inner.as_ref()?.hidden(data)
    }

    fn references(&mut self, packet: &Packet<'_>) -> References {
        let inner = self.inner.as_mut();
        let result = inner.map(|inner| catch_unwind(AssertUnwindSafe(|| inner.references(packet))));
        result.and_then(std::thread::Result::ok).unwrap_or(References::Missing)
    }

    fn shade_next(&mut self, shade: Shade, slices: &[usize]) {
        if let Some(inner) = &mut self.inner {
            inner.shade_next(shade, slices);
        }
    }

    fn shade_unknown(&mut self, shade: Shade) {
        self.unknown = Some(shade);
        if let Some(inner) = &mut self.inner {
            inner.shade_unknown(shade);
        }
    }
}
