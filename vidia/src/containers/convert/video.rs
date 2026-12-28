//! A video that is copied into another container: its settings, its packets and their times.

use std::borrow::Cow;

use super::{
    copying::{Copying, Repacking, Shown, set_types, unit_type},
    cropping::Cropping,
    own_names::{self, VFW_ID, matroska_settings},
    records,
};
#[cfg(feature = "av1")]
use crate::codecs::av1_sequence;
use crate::{
    codecs::{light, parameters},
    containers::rewrite::{BoxedRewrite, NewVideo},
    decoders::common::nal::{Framing, NalUnits},
    encoders::{
        common::{Codec, FrameDuration, VideoStream},
        mux::{matroska_codec_id, mp4_sample_entry, mp4_sample_entry_named, mp4_sample_entry_of_mpeg1},
    },
    error::{Error, Result},
    format::ContainerFormat,
    media::{ColorInfo, HdrInfo, Orientation, Packet, PixelAspect, Track, VideoCodec},
    pictures::Crop,
};

/// Where the packets of a stream have their settings, within reason.
const MOST_PACKETS: usize = 500;

#[derive(Debug, Clone)]
pub(crate) struct CopiedVideo {
    pub(super) description: NewVideo,
    repacking: Repacking,
    codec: VideoCodec,
    /// Of the old container.
    old_config: Vec<u8>,
    shown: Vec<Shown>,
    has_decoding_times: bool,
    cropping: Option<Cropping>,
}

/// Size on the screen that only the stream itself may know.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Look {
    pub(crate) size: (u32, u32),
    pub(crate) aspect: PixelAspect,
}

fn codec_of(codec: VideoCodec) -> Option<Codec> {
    Some(match codec {
        VideoCodec::H264 => Codec::H264,
        VideoCodec::Hevc => Codec::Hevc,
        VideoCodec::Av1 => Codec::Av1,
        VideoCodec::Vp9 => Codec::Vp9,
        VideoCodec::Vp8 => Codec::Vp8,
        VideoCodec::Mpeg4Part2 => Codec::Mpeg4,
        VideoCodec::Mpeg2 => Codec::Mpeg2,
        VideoCodec::Mjpeg => Codec::Mjpeg,
        VideoCodec::Ffv1 => Codec::Ffv1,
        _ => return None,
    })
}

/// The packets of a track from a time on.
fn packets_from<'a>(demuxer: &BoxedRewrite<'a>, track: u32, start: i64) -> Result<impl Iterator<Item = Packet<'a>>> {
    let mut demuxer = demuxer.boxed_clone();
    demuxer.seek(track, start)?;
    let packets = std::iter::from_fn(move || demuxer.next_packet().transpose());
    Ok(packets.flatten().filter(move |packet| packet.track == track))
}

/// What the container or else the stream tells about the light of a film of high dynamic range.
pub(crate) fn hdr_of(demuxer: &BoxedRewrite<'_>, track: &Track, start: i64) -> Result<HdrInfo> {
    /// The messages are in front of a key picture, which `start` leads to.
    const PACKETS: usize = 4;
    let Some(video) = track.video() else {
        return Ok(HdrInfo::default());
    };
    let config = &track.codec_config;
    let mut hdr = video.hdr.or(light::of_config(video.codec, config));
    if !hdr.is_complete() {
        for packet in packets_from(demuxer, track.id, start)?.take(PACKETS) {
            hdr = hdr.or(light::of_packet(video.codec, config, &packet.data));
        }
    }
    Ok(hdr)
}

/// Parameter sets of a stream with start codes, and the record made of them.
fn record_of_stream<'p>(
    track: &Track,
    codec: VideoCodec,
    packets: impl Iterator<Item = Packet<'p>>,
) -> Option<(Vec<u8>, Vec<Vec<u8>>)> {
    let types = set_types(codec);
    let type_of = |unit: &[u8]| unit_type(codec, unit);
    let mut sets: Vec<Vec<u8>> = Vec::new();
    let config = std::iter::once(Cow::Borrowed(track.codec_config.as_slice()));
    for data in config.chain(packets.take(MOST_PACKETS).map(|packet| packet.data)) {
        for (_, unit) in NalUnits::new(&data, Framing::StartCodes, 0).flatten() {
            if types.contains(&type_of(unit)) && !sets.iter().any(|set| set == unit) {
                sets.push(unit.to_vec());
            }
        }
        if types.iter().all(|&kind| sets.iter().any(|set| type_of(set) == kind)) {
            break;
        }
    }
    let of_kind = |kind: u8| -> Vec<&[u8]> {
        let found = sets.iter().filter(|set| type_of(set) == kind);
        found.map(Vec::as_slice).collect()
    };
    let record = if codec == VideoCodec::H264 {
        records::avc_record(&of_kind(7), &of_kind(8))
    } else {
        records::hevc_record([&of_kind(32), &of_kind(33), &of_kind(34)])
    };
    Some((record?, sets))
}

impl CopiedVideo {
    /// `start` is where the packets that are copied begin, in ticks of the track.
    pub(crate) fn new(
        demuxer: &BoxedRewrite<'_>,
        track: &Track,
        container: ContainerFormat,
        look: Look,
        start: i64,
    ) -> Result<Self> {
        let unsupported = || Error::Unsupported("copying a video without a codec that is known".to_owned());
        let codec = track.video().ok_or_else(unsupported)?.codec;
        let unsupported = || Error::Unsupported(format!("copying {codec} into {container}"));
        let mut config = track.codec_config.clone();
        let mut repacking = Repacking::None;
        let mut mp4_config = None;
        let packets = packets_from(demuxer, track.id, start)?;
        match codec {
            VideoCodec::H264 | VideoCodec::Hevc => {
                /// Both records begin with their version.
                const VERSION: u8 = 1;
                if config.first() != Some(&VERSION) {
                    let (record, sets) = record_of_stream(track, codec, packets).ok_or_else(unsupported)?;
                    config = record;
                    repacking = Repacking::Lengths {
                        sets,
                        has_others: false,
                    };
                }
            }
            VideoCodec::Mpeg4Part2 | VideoCodec::Mpeg1 | VideoCodec::Mpeg2 => {
                if let Some(headers_of) = parameters::header_finder(codec).filter(|_| config.is_empty()) {
                    let found = packets.take(MOST_PACKETS).find_map(|packet| {
                        let headers = headers_of(&packet.data)?;
                        Some(headers.to_vec())
                    });
                    config = found.ok_or_else(unsupported)?;
                }
                if codec == VideoCodec::Mpeg4Part2 {
                    config = parameters::without_packing_note(&config).unwrap_or(config);
                    repacking = Repacking::Unpack;
                }
            }
            VideoCodec::Vp9 => {
                let found = packets
                    .take(MOST_PACKETS)
                    .find_map(|packet| records::vp9_record(&packet.data));
                mp4_config = Some(found.ok_or_else(unsupported)?);
            }
            #[cfg(feature = "av1")]
            VideoCodec::Av1 if config.is_empty() => {
                let found = packets
                    .take(MOST_PACKETS)
                    .find_map(|packet| av1_sequence::record(&packet.data));
                config = found.ok_or_else(unsupported)?;
                repacking = Repacking::WithoutDelimiters;
            }
            #[cfg(not(feature = "av1"))]
            VideoCodec::Av1 if config.is_empty() => return Err(unsupported()),
            _ => {}
        }
        let known = codec_of(codec);
        let name = match packets_from(demuxer, track.id, start)?.next() {
            Some(packet) if known.is_none() => own_names::sample_name(demuxer, track, codec, &packet.data),
            _ => None,
        };
        let (matroska_id, config) = match known {
            Some(known) => (matroska_codec_id(known), config),
            None if codec == VideoCodec::Mpeg1 => ("V_MPEG1", config),
            None if codec == VideoCodec::Theora => ("V_THEORA", config),
            None if container == ContainerFormat::Mp4 => ("", config),
            None => matroska_settings(demuxer, track.id, codec, name, look.size).ok_or_else(unsupported)?,
        };
        if codec == VideoCodec::Prores {
            repacking = if container == ContainerFormat::Mp4 {
                Repacking::WithAtom
            } else {
                Repacking::WithoutAtom
            };
        }
        let stream = known.map(|known| VideoStream {
            codec: known,
            width: look.size.0,
            height: look.size.1,
            frame_duration: FrameDuration::new(1, 1),
            codec_config: mp4_config.unwrap_or_else(|| config.clone()),
        });
        let mp4_entry = match stream {
            Some(stream) => Some(mp4_sample_entry(&stream, &[])),
            None if codec == VideoCodec::Mpeg1 => Some(mp4_sample_entry_of_mpeg1(look.size, &config)),
            None => {
                name.map(|name| mp4_sample_entry_named(name, look.size, &own_names::mp4_settings(codec, look.size)))
            }
        };
        if container == ContainerFormat::Mp4 && mp4_entry.is_none() {
            return Err(unsupported());
        }
        Ok(Self {
            description: NewVideo {
                track: track.id,
                width: look.size.0,
                height: look.size.1,
                pixel_aspect: look.aspect,
                color: track
                    .video()
                    .map(|video| video.color)
                    .filter(|&color| color != ColorInfo::default()),
                hdr: hdr_of(demuxer, track, start)?,
                scanning: track.video().and_then(|video| video.scanning),
                has_new_rate: false,
                config,
                matroska_id,
                mp4_entry,
            },
            repacking,
            codec,
            old_config: track.codec_config.clone(),
            shown: Vec::new(),
            cropping: None,
            has_decoding_times: container == ContainerFormat::Matroska && matroska_id == VFW_ID,
        })
    }

    /// With the pictures of all packets that will come.
    pub(crate) fn showing(self, shown: Vec<Shown>) -> Self {
        Self { shown, ..self }
    }

    /// Showing only this part of the pictures, or a bit more where borders of the codec lie in steps.
    pub(crate) fn cropped(mut self, wanted: Crop) -> Result<Self> {
        let video = &mut self.description;
        let cropping = Cropping::new(self.codec, &video.config, (video.width, video.height), wanted)?;
        let record = cropping.record(&video.config)?;
        (video.width, video.height) = (cropping.crop.width, cropping.crop.height);
        self.cropping = Some(cropping);
        Ok(self.with_settings(record))
    }

    pub(crate) fn crop(&self) -> Option<Crop> {
        self.cropping.as_ref().map(|cropping| cropping.crop)
    }

    /// With other settings of H.264 or HEVC.
    pub(crate) fn with_settings(mut self, record: Vec<u8>) -> Self {
        let video = &mut self.description;
        let stream = VideoStream {
            codec: if self.codec == VideoCodec::Hevc {
                Codec::Hevc
            } else {
                Codec::H264
            },
            width: video.width,
            height: video.height,
            frame_duration: FrameDuration::new(1, 1),
            codec_config: record.clone(),
        };
        video.mp4_entry = Some(mp4_sample_entry(&stream, &[]));
        video.config = record;
        self
    }

    pub(crate) const fn description(&self) -> &NewVideo {
        &self.description
    }

    pub(crate) fn copying(&self) -> Copying {
        let shown: Vec<i64> = self
            .shown
            .iter()
            .flat_map(|shown| [shown.pts, shown.packed])
            .flatten()
            .collect();
        let mut decoded = shown.clone();
        decoded.sort_unstable();
        // decoding begins so much earlier that no picture is shown before it
        let delay = decoded.iter().zip(&shown).map(|(decoded, shown)| decoded - shown).max();
        if !self.has_decoding_times {
            for time in &mut decoded {
                *time -= delay.unwrap_or(0);
            }
        }
        Copying {
            repacking: self.repacking.clone(),
            codec: self.codec,
            shown: self.shown.clone().into_iter(),
            decoded: decoded.into_iter(),
            has_decoding_times: self.has_decoding_times,
            old_config: self.old_config.clone(),
            config: self.description.config.clone(),
            cropping: self.cropping.clone(),
            other_settings: None,
        }
    }
}

pub(super) fn orientation_of(track: &Track) -> Orientation {
    track.video().map_or(Orientation::UPRIGHT, |video| video.orientation)
}
