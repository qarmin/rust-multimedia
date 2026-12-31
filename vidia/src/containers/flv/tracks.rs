//! The tracks of a file, from its script tag and the first tags of every track.

use std::{collections::BTreeSet, time::Duration};

use memchr::memmem;

use super::{
    FlvDemuxer, PROBE_TAGS,
    tag::{Body, Content, SCRIPT, TAIL, Tag},
};
#[cfg(feature = "convert")]
use crate::containers::convert::{Law, Pcm, PcmValue, SoundCodec, SoundSettings};
use crate::{
    codecs::{aac, order::units_of_record, parameters},
    media::{AudioCodec, Orientation, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
    video_reader::USUAL_DELAY,
};

const MILLISECONDS: u32 = 1000;
const A_LAW: u8 = 7;
const MU_LAW: u8 = 8;
/// Behind the first picture or sound: records of live streams start at any time.
const PROBE_TIME: i64 = 5000;

/// Numbers of the script tag at the start, found by name: other values in between may be of any type.
pub(super) fn metadata(data: &[u8], name: &str) -> Option<f64> {
    const NUMBER: u8 = 0;
    let mut key = (name.len() as u16).to_be_bytes().to_vec();
    key.extend_from_slice(name.as_bytes());
    key.push(NUMBER);
    let value = data.get(memmem::find(data, &key)? + key.len()..)?.first_chunk::<8>()?;
    Some(f64::from_be_bytes(*value)).filter(|value| value.is_finite() && *value > 0.0)
}

/// A track of sound, by the first byte of a tag or by the name of the codec in newer headers. The settings of the codec know better
/// where it has some.
fn sound(first: u8, id: Option<[u8; 4]>, config: &[u8]) -> TrackKind {
    const LOWEST_RATE: u32 = 5512;
    const TELEPHONE_RATE: u32 = 8000;
    const MP3: u8 = 2;
    const AAC: u8 = 10;
    const MP3_OF_8_KHZ: u8 = 14;
    if let Some(id) = id {
        let codec = match &id {
            b"mp4a" => AudioCodec::Aac,
            b"ac-3" | b"ec-3" => AudioCodec::Ac3,
            b"fLaC" => AudioCodec::Flac,
            b".mp3" => AudioCodec::Mpeg,
            b"Opus" => AudioCodec::Opus,
            _ => AudioCodec::Other,
        };
        let (sample_rate, channels) = settings(codec, config).unwrap_or_default();
        return TrackKind::Audio {
            codec,
            sample_rate,
            channels,
        };
    }
    let codec = match first >> 4 {
        AAC => AudioCodec::Aac,
        MP3 | MP3_OF_8_KHZ => AudioCodec::Mpeg,
        _ => AudioCodec::Other,
    };
    let told = || {
        let rate = match (first >> 4, first >> 2 & 3) {
            (A_LAW | MU_LAW | MP3_OF_8_KHZ, _) => TELEPHONE_RATE,
            (_, 0) => LOWEST_RATE,
            (_, step) => 11_025 << (step - 1),
        };
        (rate, u16::from(first & 1) + 1)
    };
    let (sample_rate, channels) = settings(codec, config).unwrap_or_else(told);
    TrackKind::Audio {
        codec,
        sample_rate,
        channels,
    }
}

/// Sound of older codecs that other containers can hold as well.
#[cfg(feature = "convert")]
pub(super) fn settings_of_mark(mark: u8, track: &Track) -> Option<SoundSettings> {
    /// In the order of bytes of the computer that wrote it, which has long been the same.
    const PCM: u8 = 0;
    const LITTLE_ENDIAN_PCM: u8 = 3;
    const HAS_16_BITS: u8 = 2;
    match mark >> 4 {
        A_LAW => Law::A.settings(track),
        MU_LAW => Law::Mu.settings(track),
        PCM | LITTLE_ENDIAN_PCM => {
            let (bits, value) = if mark & HAS_16_BITS == 0 {
                (8, PcmValue::Unsigned)
            } else {
                (16, PcmValue::Signed)
            };
            Pcm::new(bits, false, value).map(|pcm| SoundSettings::Codec(SoundCodec::Pcm(pcm)))
        }
        _ => None,
    }
}

/// Rate and channels in the settings of a codec.
fn settings(codec: AudioCodec, config: &[u8]) -> Option<(u32, u16)> {
    const RATE_OF_OPUS: u32 = 48_000;
    const CHANNELS_OF_OPUS: usize = 9;
    match codec {
        AudioCodec::Aac => aac::rate_and_channels(config).filter(|&(_, channels)| channels > 0),
        AudioCodec::Opus if config.starts_with(b"OpusHead") => {
            Some((RATE_OF_OPUS, config.get(CHANNELS_OF_OPUS).copied()?.into()))
        }
        _ => None,
    }
}

/// Size of the picture from the settings of the codec or, for VP9 and AV1, from a frame.
fn coded_size(codec: VideoCodec, content: Content, payload: &[u8]) -> Option<(u32, u32)> {
    const HEAD_OF_AV1: usize = 4;
    let size = match (codec, content) {
        (VideoCodec::H264 | VideoCodec::Hevc, Content::Config) => units_of_record(codec, payload)
            .into_iter()
            .find_map(|unit| parameters::picture_size(codec, unit)),
        (VideoCodec::Av1, Content::Config) => parameters::picture_size(codec, payload.get(HEAD_OF_AV1..)?),
        (VideoCodec::Vp9 | VideoCodec::Av1, Content::Frame { .. }) => parameters::picture_size(codec, payload),
        _ => None,
    };
    size.filter(|&(width, height)| width > 0 && height > 0)
}

impl FlvDemuxer<'_> {
    pub(super) fn find_tracks(&mut self) {
        let mut script: &[u8] = &[];
        let mut without_size = BTreeSet::new();
        let mut start = None;
        for _ in 0..PROBE_TAGS {
            let tag = match self.next_tag() {
                Ok(Some(tag)) => tag,
                Ok(None) => break,
                Err(_) => continue,
            };
            if tag.kind == SCRIPT {
                if script.is_empty() {
                    script = self.data.get(tag.body()..tag.end()).unwrap_or_default();
                }
                continue;
            }
            let data = &*self.body(tag);
            if start.is_some_and(|start| tag.time.saturating_sub(start) > PROBE_TIME) {
                break;
            }
            let bodies = Body::all(tag, data).unwrap_or_default();
            // settings may be told at zero even when all else comes late
            if bodies.iter().any(|body| matches!(body.content, Content::Frame { .. })) {
                start.get_or_insert(tag.time);
            }
            for body in bodies {
                self.add_track(body, data, script, &mut without_size);
            }
        }
        let stated = metadata(script, "duration").and_then(|seconds| Duration::try_from_secs_f64(seconds).ok());
        let length = start.and_then(|start| self.last_time(start));
        self.stated = stated.filter(|stated| !stated.is_zero());
        self.info.duration = self
            .stated
            .map(|stated| without_start(stated, start, length))
            .or(length);
    }

    /// Adds the track that the body belongs to when it is new. The size that the script states holds only until the
    /// stream tells it.
    fn add_track(&mut self, body: Body, data: &[u8], script: &[u8], without_size: &mut BTreeSet<u32>) {
        let id = body.track();
        let payload = body.payload(data);
        let size = body.codec.and_then(|codec| coded_size(codec, body.content, payload));
        if let Some(track) = self.info.tracks.iter_mut().find(|track| track.id == id) {
            if let Some((width, height)) = size
                && let TrackKind::Video(video) = &mut track.kind
                && without_size.remove(&id)
            {
                (video.width, video.height) = (width, height);
            }
            return;
        }
        if body.content == Content::Nothing {
            return;
        }
        let config = if body.content == Content::Config { payload } else { &[] };
        let kind = if let Some(codec) = body.codec {
            if size.is_none() {
                without_size.insert(id);
            }
            let stated = metadata(script, "width").zip(metadata(script, "height"));
            let stated = stated.map(|(width, height)| (width as u32, height as u32));
            let (width, height) = size.or(stated).unwrap_or_default();
            TrackKind::Video(VideoTrack {
                codec,
                width,
                height,
                orientation: Orientation::UPRIGHT,
                pixel_aspect: None,
                color: Default::default(),
                hdr: Default::default(),
                scanning: None,
            })
        } else {
            let mark = data.first().copied().unwrap_or(0);
            #[cfg(feature = "convert")]
            if body.id().is_none() {
                self.sound_marks.insert(id, mark);
            }
            sound(mark, body.id(), config)
        };
        self.info.tracks.push(Track {
            id,
            kind,
            time_base: TimeBase::new(1, MILLISECONDS),
            duration: None,
            packet_count: None,
            byte_count: None,
            nominal_frame_rate: body.codec.and_then(|_| metadata(script, "framerate")),
            codec_config: config.to_vec(),
        });
    }

    /// Time from the start to the last tag, which the size behind it leads to.
    fn last_time(&self, start_time: i64) -> Option<Duration> {
        let size = u32::from_be_bytes(*self.data.last_chunk::<TAIL>()?) as usize;
        let start = self.data.len().checked_sub(size.checked_add(TAIL)?)?;
        let time = Tag::parse(self.data, start)?.time.saturating_sub(start_time);
        u64::try_from(time)
            .ok()
            .filter(|&time| time > 0)
            .map(Duration::from_millis)
    }
}

/// Some writers state the length and others the end, which differ in recordings of streams that had run for a while.
fn without_start(stated: Duration, start: Option<i64>, length: Option<Duration>) -> Duration {
    let start = start
        .and_then(|start| u64::try_from(start).ok())
        .map(Duration::from_millis);
    start
        .filter(|start| start.as_secs_f64() > USUAL_DELAY)
        .zip(length)
        .filter(|&(start, length)| stated.saturating_sub(length) > start / 2)
        .map_or(stated, |(start, _)| stated.saturating_sub(start))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "vp9")]
    #[test]
    fn size_of_a_vp9_frame() {
        // 352x288, profile 0
        let key = [0x82, 0x49, 0x83, 0x42, 0x00, 0x15, 0xF0, 0x11, 0xF0, 0x00];
        let frame = Content::Frame { composition: 0 };
        assert_eq!(coded_size(VideoCodec::Vp9, frame, &key), Some((352, 288)));
        assert_eq!(coded_size(VideoCodec::Vp9, Content::Config, &key), None);
        assert_eq!(coded_size(VideoCodec::Vp9, frame, &key[..6]), None);
    }

    #[test]
    fn settings_tell_more_about_sound_than_tags() {
        let read = |first, id: Option<&[u8; 4]>, config| match sound(first, id.copied(), config) {
            TrackKind::Audio {
                sample_rate, channels, ..
            } => (sample_rate, channels),
            _ => unreachable!(),
        };
        // every tag with AAC says 44.1 kHz and stereo
        assert_eq!(read(0xAF, None, &[0x11, 0x88]), (48_000, 1));
        assert_eq!(read(0xAF, None, &[]), (44_100, 2));
        assert_eq!(read(0x90, Some(b"mp4a"), &[0x12, 0x10]), (44_100, 2));
        assert_eq!(read(0x90, Some(b"Opus"), b"OpusHead\x01\x06\0\0"), (48_000, 6));
        assert_eq!(read(0x72, None, &[]), (8000, 1));
        assert_eq!(read(0x2E, None, &[]), (44_100, 1));
    }
}
