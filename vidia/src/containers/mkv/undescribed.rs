//! Clusters of a file that lost all in front of them, or also the beginning of the first one.

use std::collections::BTreeMap;

use super::{
    Cluster, MendedHead, MkvDemuxer,
    element::{Element, id},
    tracks::{MkvTrack, NANOSECONDS, Packing, SegmentInfo, TYPE_AUDIO, TYPE_VIDEO},
    writer::{DEFAULT_HEADER, write_element, write_unsigned},
};
use crate::{
    Cancel, Limits,
    containers::undescribed::{Description, MOST_BYTES, MOST_PACKETS, Remains, SoundName},
    error::Error,
    media::{MediaInfo, Packet, Track, TrackKind, VideoCodec},
};

/// Numbers that tracks may have; programs count from one.
const TRACKS: std::ops::RangeInclusive<u32> = 1..=32;
const TYPE_TEXT: u64 = 17;
const UNKNOWN_SIZE: [u8; 8] = [0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF];

/// Packets that nothing describes, and where they begin.
pub(crate) struct Undescribed<'a> {
    pub(crate) remains: Remains<'a>,
    /// The first element with blocks, and the time of its cluster.
    first_block: (usize, i64),
}

impl<'a> MkvDemuxer<'a> {
    /// Reads the first clusters without knowing the tracks.
    pub(crate) fn undescribed(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Option<Undescribed<'a>> {
        let segment_info = SegmentInfo::default();
        let track = |number| MkvTrack {
            info: Track {
                id: number,
                kind: TrackKind::Other,
                time_base: segment_info.base,
                duration: None,
                packet_count: None,
                byte_count: None,
                nominal_frame_rate: None,
                codec_config: Vec::new(),
            },
            packing: Packing::None,
            delay: 0,
        };
        let mut demuxer = Self {
            data,
            head: &[],
            first_block: None,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo::default(),
            tracks: TRACKS.map(track).collect(),
            segment: Element {
                id: id::SEGMENT,
                offset: 0,
                start: 0,
                end: None,
            },
            longer_end: None,
            segment_info,
            errors: Vec::new(),
            cursor: super::Cursor::default(),
            selected: None,
            moved_by: 0,
            verifies_checksums: false,
            last_group: None,
            last_time: 0,
            gap: super::recovery::Gap::default(),
        };
        demuxer.read_undescribed(cancel)
    }

    /// Blocks of tracks that the new beginning does not describe are no damage.
    pub(crate) fn leave_out_others(&mut self) {
        self.errors.push(Error::Malformed {
            what: "Matroska file: tracks without a description",
            offset: 0,
        });
    }

    fn read_undescribed(&mut self, cancel: &Cancel) -> Option<Undescribed<'a>> {
        // blocks of a cluster whose beginning is lost
        self.cursor.cluster = Some(Cluster { end: None, time: 0 });
        let mut packets: Vec<Packet<'a>> = Vec::new();
        let mut first_block = None;
        let mut early = None;
        let mut bytes = 0;
        while packets.len() < MOST_PACKETS && bytes < MOST_BYTES && !cancel.is_cancelled() {
            let position = self.cursor.position;
            if position >= self.data.len() {
                break;
            }
            let step = match self.cursor.cluster {
                Some(cluster) => self.step_cluster(cluster),
                None => self.step_top_level(),
            };
            let time = self.cursor.cluster.map(|cluster| cluster.time);
            if step.is_ok() && self.cursor.cluster.is_none() && early.is_none() {
                early = Some(packets.len());
            }
            let frames: Vec<_> = self.cursor.frames.drain(..).collect();
            if let Some(time) = time.filter(|_| step.is_ok() && !frames.is_empty()) {
                first_block.get_or_insert((position, time));
            }
            for frame in frames {
                if let Ok(Some(packet)) = self.packet(frame) {
                    bytes += packet.data.len();
                    packets.push(packet);
                }
            }
        }
        let early = early.unwrap_or(packets.len());
        let moved = time_of_first_cluster(&packets, early);
        for packet in packets.iter_mut().take(early) {
            packet.pts = packet.pts.map(|pts| pts.saturating_add(moved));
        }
        let (place, time) = first_block?;
        let is_early = packets.get(early).is_none_or(|packet| (place as u64) < packet.offset);
        let mut tracks: Vec<Track> = self.tracks.iter().map(|track| track.info.clone()).collect();
        tracks.retain(|track| packets.iter().any(|packet| packet.track == track.id));
        (!packets.is_empty()).then_some(Undescribed {
            remains: Remains { tracks, packets },
            first_block: (place, if is_early { time + moved } else { time }),
        })
    }
}

/// Time of the cluster that the first packets belong to, whose own is lost: they end where the next one begins.
fn time_of_first_cluster(packets: &[Packet<'_>], early: usize) -> i64 {
    let (first, behind) = packets.split_at_checked(early).unwrap_or((packets, &[]));
    let mut times: BTreeMap<u32, Vec<i64>> = BTreeMap::new();
    for packet in first {
        times.entry(packet.track).or_default().extend(packet.pts);
    }
    let rising = times.iter().filter(|(_, times)| times.is_sorted() && times.len() > 1);
    let starts = rising.filter_map(|(track, times)| {
        let next = behind.iter().find(|packet| packet.track == *track)?.pts?;
        let (first, last) = (times.first()?, times.last()?);
        let step = (last - first) / (times.len() as i64 - 1).max(1);
        Some((times.len(), next - step - last))
    });
    starts.max().map_or(0, |(_, start)| start.max(0))
}

impl Undescribed<'_> {
    /// A new beginning that describes these tracks.
    pub(crate) fn describe(&self, descriptions: &[Description]) -> Option<MendedHead> {
        let mut info = Vec::new();
        write_unsigned(
            &mut info,
            id::TIMESTAMP_SCALE,
            u64::from(SegmentInfo::default().base.numerator),
        );
        let mut entries = Vec::new();
        for description in descriptions {
            write_element(&mut entries, id::TRACK_ENTRY, &entry(description)?);
        }
        let mut head = DEFAULT_HEADER.to_vec();
        head.extend(id::SEGMENT.to_be_bytes());
        head.extend(UNKNOWN_SIZE);
        write_element(&mut head, id::INFO, &info);
        write_element(&mut head, id::TRACKS, &entries);
        Some(MendedHead {
            bytes: head,
            first_block: Some(self.first_block),
            damage: Vec::new(),
        })
    }
}

fn entry(description: &Description) -> Option<Vec<u8>> {
    let mut entry = Vec::new();
    write_unsigned(&mut entry, id::TRACK_NUMBER, description.track.into());
    write_unsigned(&mut entry, id::TRACK_UID, description.track.into());
    let layer;
    let name = match (&description.kind, description.sound) {
        (TrackKind::Video(video), _) => {
            write_unsigned(&mut entry, id::TRACK_TYPE, TYPE_VIDEO);
            let mut look = Vec::new();
            write_unsigned(&mut look, id::PIXEL_WIDTH, video.width.into());
            write_unsigned(&mut look, id::PIXEL_HEIGHT, video.height.into());
            write_element(&mut entry, id::VIDEO, &look);
            video_name(video.codec)?
        }
        (_, Some(SoundName::PlainText)) => {
            write_unsigned(&mut entry, id::TRACK_TYPE, TYPE_TEXT);
            "S_TEXT/UTF8"
        }
        (
            TrackKind::Audio {
                sample_rate, channels, ..
            },
            Some(sound),
        ) => {
            write_unsigned(&mut entry, id::TRACK_TYPE, TYPE_AUDIO);
            let mut audio = Vec::new();
            write_element(
                &mut audio,
                id::SAMPLING_FREQUENCY,
                &f64::from(*sample_rate).to_be_bytes(),
            );
            write_unsigned(&mut audio, id::CHANNELS, (*channels).into());
            write_element(&mut entry, id::AUDIO, &audio);
            match sound {
                SoundName::Aac => "A_AAC",
                SoundName::Ac3 => "A_AC3",
                SoundName::EnhancedAc3 => "A_EAC3",
                SoundName::Opus => "A_OPUS",
                SoundName::Flac => "A_FLAC",
                SoundName::Dts => "A_DTS",
                SoundName::PlainText | SoundName::Plain | SoundName::Law { .. } => return None,
                SoundName::Mpeg(number) => {
                    layer = format!("A_MPEG/L{number}");
                    &layer
                }
            }
        }
        _ => return None,
    };
    write_element(&mut entry, id::CODEC_ID, name.as_bytes());
    if !description.config.is_empty() {
        write_element(&mut entry, id::CODEC_PRIVATE, &description.config);
    }
    if let Some(rate) = description.frame_rate {
        write_unsigned(
            &mut entry,
            id::DEFAULT_DURATION,
            (f64::from(NANOSECONDS) / rate).round() as u64,
        );
    }
    Some(entry)
}

const fn video_name(codec: VideoCodec) -> Option<&'static str> {
    Some(match codec {
        VideoCodec::H264 => "V_MPEG4/ISO/AVC",
        VideoCodec::Hevc => "V_MPEGH/ISO/HEVC",
        VideoCodec::Av1 => "V_AV1",
        VideoCodec::Vp8 => "V_VP8",
        VideoCodec::Vp9 => "V_VP9",
        VideoCodec::Mpeg1 => "V_MPEG1",
        VideoCodec::Mpeg2 => "V_MPEG2",
        VideoCodec::Mpeg4Part2 => "V_MPEG4/ISO/ASP",
        VideoCodec::Mjpeg => "V_MJPEG",
        _ => return None,
    })
}
