//! Matroska: a segment with a seek head, the track, clusters of simple blocks and cues at the end.

use std::io::{self, Seek, SeekFrom, Write};

use crate::encoders::{
    common::{Codec, EncodedPacket, VideoStream},
    mux::sound::{SoundCodec, SoundStream},
};

const ID_EBML: u32 = 0x1A45_DFA3;
const ID_SEGMENT: u32 = 0x1853_8067;
const ID_SEEK_HEAD: u32 = 0x114D_9B74;
const ID_SEEK: u32 = 0x4DBB;
const ID_SEEK_ID: u32 = 0x53AB;
const ID_SEEK_POSITION: u32 = 0x53AC;
const ID_INFO: u32 = 0x1549_A966;
const ID_TIMECODE_SCALE: u32 = 0x2A_D7B1;
const ID_DURATION: u32 = 0x4489;
const ID_MUXING_APP: u32 = 0x4D80;
const ID_WRITING_APP: u32 = 0x5741;
const ID_TRACKS: u32 = 0x1654_AE6B;
const ID_TRACK_ENTRY: u32 = 0xAE;
const ID_TRACK_NUMBER: u32 = 0xD7;
const ID_TRACK_UID: u32 = 0x73C5;
const ID_TRACK_TYPE: u32 = 0x83;
const ID_CODEC_ID: u32 = 0x86;
const ID_CODEC_PRIVATE: u32 = 0x63A2;
const ID_DEFAULT_DURATION: u32 = 0x23_E383;
const ID_VIDEO: u32 = 0xE0;
const ID_PIXEL_WIDTH: u32 = 0xB0;
const ID_PIXEL_HEIGHT: u32 = 0xBA;
const ID_CODEC_DELAY: u32 = 0x56AA;
const ID_SEEK_PRE_ROLL: u32 = 0x56BB;
const ID_AUDIO: u32 = 0xE1;
const ID_SAMPLING_FREQUENCY: u32 = 0xB5;
const ID_CHANNELS: u32 = 0x9F;
const ID_CLUSTER: u32 = 0x1F43_B675;
const ID_CLUSTER_TIMECODE: u32 = 0xE7;
const ID_SIMPLE_BLOCK: u32 = 0xA3;
const ID_CUES: u32 = 0x1C53_BB6B;
const ID_CUE_POINT: u32 = 0xBB;
const ID_CUE_TIME: u32 = 0xB3;
const ID_CUE_TRACK_POSITIONS: u32 = 0xB7;
const ID_CUE_TRACK: u32 = 0xF7;
const ID_CUE_CLUSTER_POSITION: u32 = 0xF1;
const ID_TAGS: u32 = 0x1254_C367;
const ID_TAG: u32 = 0x7373;
const ID_TARGETS: u32 = 0x63C0;
const ID_SIMPLE_TAG: u32 = 0x67C8;
const ID_TAG_NAME: u32 = 0x45A3;
const ID_TAG_STRING: u32 = 0x4487;
const ID_DOC_TYPE: u32 = 0x4282;
const ID_EBML_VERSION: u32 = 0x4286;
const ID_EBML_READ_VERSION: u32 = 0x42F7;
const ID_EBML_MAX_ID_LENGTH: u32 = 0x42F2;
const ID_EBML_MAX_SIZE_LENGTH: u32 = 0x42F3;
const ID_DOC_TYPE_VERSION: u32 = 0x4287;
const ID_DOC_TYPE_READ_VERSION: u32 = 0x4285;

const TRACK_TYPE_VIDEO: u64 = 1;
const TRACK_NUMBER: u64 = 1;
const TRACK_TYPE_AUDIO: u64 = 2;
const SOUND_TRACK_NUMBER: u64 = 2;
/// What Opus needs in front of a place to sound right there, RFC 7845 section 4.6.
const OPUS_PRE_ROLL_NANOS: u64 = 80_000_000;
const NANOS: u64 = 1_000_000_000;
const NANOS_PER_MILLI: u64 = 1_000_000;
const MILLIS: u64 = 1000;
const KEY_FLAG: u8 = 0x80;
/// A block stores its time relative to the cluster in 16 bits.
const MAX_CLUSTER_MILLIS: i64 = 30_000;
const MIN_CLUSTER_MILLIS: i64 = 1000;
const APP_NAME: &str = "widoe";
const UNKNOWN_SIZE: u64 = 0x00FF_FFFF_FFFF_FFFF;

fn id_bytes(id: u32) -> Vec<u8> {
    id.to_be_bytes().iter().copied().skip_while(|&byte| byte == 0).collect()
}

fn size_bytes(size: u64, width: usize) -> Vec<u8> {
    let marked = size | (1 << (7 * width));
    marked.to_be_bytes()[8 - width..].to_vec()
}

fn minimal_width(size: u64) -> usize {
    (1..8).find(|&width| size < (1 << (7 * width)) - 1).unwrap_or(8)
}

fn element(id: u32, body: &[u8]) -> Vec<u8> {
    let mut out = id_bytes(id);
    out.extend(size_bytes(body.len() as u64, minimal_width(body.len() as u64)));
    out.extend_from_slice(body);
    out
}

fn unsigned(id: u32, value: u64) -> Vec<u8> {
    let bytes = value.to_be_bytes();
    let skip = bytes.iter().take(7).take_while(|&&byte| byte == 0).count();
    element(id, &bytes[skip..])
}

fn text(id: u32, value: &str) -> Vec<u8> {
    element(id, value.as_bytes())
}

/// Tags of the whole file, RFC 9559 section 5.1.8. Empty when there are none.
fn tags(tags: &[(String, String)]) -> Vec<u8> {
    if tags.is_empty() {
        return Vec::new();
    }
    let mut body = element(ID_TARGETS, &[]);
    for (name, value) in tags {
        body.extend(element(
            ID_SIMPLE_TAG,
            &[text(ID_TAG_NAME, name), text(ID_TAG_STRING, value)].concat(),
        ));
    }
    element(ID_TAGS, &element(ID_TAG, &body))
}

/// How Matroska names a codec.
pub(super) const fn codec_id(codec: Codec) -> &'static str {
    match codec {
        Codec::H264 => "V_MPEG4/ISO/AVC",
        Codec::Vp8 => "V_VP8",
        Codec::Vp9 => "V_VP9",
        Codec::Hevc => "V_MPEGH/ISO/HEVC",
        Codec::Av1 => "V_AV1",
        Codec::Mjpeg => "V_MJPEG",
        Codec::Mpeg4 => "V_MPEG4/ISO/ASP",
        Codec::Mpeg2 => "V_MPEG2",
        Codec::Ffv1 => "V_FFV1",
    }
}

/// The track of sound, and how much of it is written.
struct SoundTrack {
    stream: SoundStream,
    /// Samples of each channel.
    written: u64,
}

impl SoundTrack {
    /// The time of a sample.
    fn millis(&self, sample: u64) -> i64 {
        let millis = u128::from(sample) * u128::from(MILLIS) / u128::from(self.stream.sample_rate);
        i64::try_from(millis).unwrap_or(i64::MAX)
    }
}

fn sound_entry(stream: &SoundStream) -> Vec<u8> {
    let name = match stream.codec {
        SoundCodec::Aac => "A_AAC",
        SoundCodec::Opus => "A_OPUS",
        SoundCodec::Flac => "A_FLAC",
        SoundCodec::Mp3 => "A_MPEG/L3",
    };
    let mut entry = vec![
        unsigned(ID_TRACK_NUMBER, SOUND_TRACK_NUMBER),
        unsigned(ID_TRACK_UID, SOUND_TRACK_NUMBER),
        unsigned(ID_TRACK_TYPE, TRACK_TYPE_AUDIO),
        text(ID_CODEC_ID, name),
    ];
    if !stream.codec_config.is_empty() {
        entry.push(element(ID_CODEC_PRIVATE, &stream.codec_config));
    }
    if stream.lead > 0 {
        let nanos = u64::from(stream.lead) * NANOS / u64::from(stream.sample_rate);
        entry.push(unsigned(ID_CODEC_DELAY, nanos));
    }
    if stream.codec == SoundCodec::Opus {
        entry.push(unsigned(ID_SEEK_PRE_ROLL, OPUS_PRE_ROLL_NANOS));
    }
    let rate = f64::from(stream.sample_rate).to_be_bytes();
    entry.push(element(
        ID_AUDIO,
        &[
            element(ID_SAMPLING_FREQUENCY, &rate),
            unsigned(ID_CHANNELS, u64::from(stream.channels)),
        ]
        .concat(),
    ));
    element(ID_TRACK_ENTRY, &entry.concat())
}

pub(super) struct MkvMuxer<W: Write + Seek> {
    writer: W,
    stream: VideoStream,
    sound: Option<SoundTrack>,
    segment_start: u64,
    segment_size_at: u64,
    duration_at: u64,
    cues_seek_at: u64,
    position: u64,
    cluster: Vec<u8>,
    cluster_start: i64,
    cluster_position: u64,
    cues: Vec<(i64, u64)>,
    last_millis: i64,
}

impl<W: Write + Seek> MkvMuxer<W> {
    pub(super) fn new(
        mut writer: W,
        stream: &VideoStream,
        sound: Option<&SoundStream>,
        wanted_tags: &[(String, String)],
    ) -> io::Result<Self> {
        let mut header = Vec::new();
        let ebml: Vec<u8> = [
            unsigned(ID_EBML_VERSION, 1),
            unsigned(ID_EBML_READ_VERSION, 1),
            unsigned(ID_EBML_MAX_ID_LENGTH, 4),
            unsigned(ID_EBML_MAX_SIZE_LENGTH, 8),
            text(ID_DOC_TYPE, "matroska"),
            unsigned(ID_DOC_TYPE_VERSION, 4),
            unsigned(ID_DOC_TYPE_READ_VERSION, 2),
        ]
        .concat();
        header.extend(element(ID_EBML, &ebml));
        header.extend(id_bytes(ID_SEGMENT));
        let segment_size_at = header.len() as u64;
        header.extend(size_bytes(UNKNOWN_SIZE, 8));
        let segment_start = header.len() as u64;

        // The seek head has a fixed size, so that the position of the cues can be written into it at the end.
        let seek_entry = |id: u32, position: u64| {
            element(
                ID_SEEK,
                &[
                    element(ID_SEEK_ID, &id_bytes(id)),
                    element(ID_SEEK_POSITION, &position.to_be_bytes()),
                ]
                .concat(),
            )
        };
        let tags = tags(wanted_tags);
        let seek_head = |info: u64, tracks: u64, tags_position: u64| {
            let mut entries = vec![seek_entry(ID_INFO, info), seek_entry(ID_TRACKS, tracks)];
            if !tags.is_empty() {
                entries.push(seek_entry(ID_TAGS, tags_position));
            }
            entries.push(seek_entry(ID_CUES, 0));
            element(ID_SEEK_HEAD, &entries.concat())
        };

        let info_position = seek_head(0, 0, 0).len() as u64;
        let mut info_body = Vec::new();
        info_body.extend(unsigned(ID_TIMECODE_SCALE, NANOS_PER_MILLI));
        info_body.extend(text(ID_MUXING_APP, APP_NAME));
        info_body.extend(text(ID_WRITING_APP, APP_NAME));
        let duration_in_info = info_body.len() as u64;
        info_body.extend(element(ID_DURATION, &0.0_f64.to_be_bytes()));
        let info = element(ID_INFO, &info_body);
        let tracks_position = info_position + info.len() as u64;
        let tracks = Self::tracks(stream, sound);

        let seek_head = seek_head(info_position, tracks_position, tracks_position + tracks.len() as u64);
        let cues_seek_at = segment_start + seek_head.len() as u64 - 8;
        let duration_at = segment_start + info_position + (info.len() - info_body.len()) as u64 + duration_in_info + 3;
        header.extend(seek_head);
        header.extend(info);
        header.extend(tracks);
        header.extend(tags);
        writer.write_all(&header)?;
        Ok(Self {
            writer,
            stream: stream.clone(),
            sound: sound.map(|stream| SoundTrack {
                stream: stream.clone(),
                written: 0,
            }),
            segment_start,
            segment_size_at,
            duration_at,
            cues_seek_at,
            position: header.len() as u64,
            cluster: Vec::new(),
            cluster_start: 0,
            cluster_position: 0,
            cues: Vec::new(),
            last_millis: 0,
        })
    }

    fn tracks(stream: &VideoStream, sound: Option<&SoundStream>) -> Vec<u8> {
        let nanos =
            u64::from(stream.frame_duration.numerator) * 1_000_000_000 / u64::from(stream.frame_duration.denominator);
        let mut entry = vec![
            unsigned(ID_TRACK_NUMBER, TRACK_NUMBER),
            unsigned(ID_TRACK_UID, TRACK_NUMBER),
            unsigned(ID_TRACK_TYPE, TRACK_TYPE_VIDEO),
            text(ID_CODEC_ID, codec_id(stream.codec)),
            unsigned(ID_DEFAULT_DURATION, nanos),
        ];
        // that of VP9 is only for MP4
        if !stream.codec_config.is_empty() && stream.codec != Codec::Vp9 {
            entry.push(element(ID_CODEC_PRIVATE, &stream.codec_config));
        }
        entry.push(element(
            ID_VIDEO,
            &[
                unsigned(ID_PIXEL_WIDTH, u64::from(stream.width)),
                unsigned(ID_PIXEL_HEIGHT, u64::from(stream.height)),
            ]
            .concat(),
        ));
        let mut entries = element(ID_TRACK_ENTRY, &entry.concat());
        entries.extend(sound.map(sound_entry).unwrap_or_default());
        element(ID_TRACKS, &entries)
    }

    fn millis(&self, pts: i64) -> i64 {
        let frame = self.stream.frame_duration;
        (i128::from(pts) * i128::from(frame.numerator) * i128::from(MILLIS) / i128::from(frame.denominator)) as i64
    }

    fn flush_cluster(&mut self) -> io::Result<()> {
        if self.cluster.is_empty() {
            return Ok(());
        }
        let mut body = unsigned(ID_CLUSTER_TIMECODE, self.cluster_start as u64);
        body.append(&mut self.cluster);
        let bytes = element(ID_CLUSTER, &body);
        self.writer.write_all(&bytes)?;
        self.position += bytes.len() as u64;
        Ok(())
    }

    /// Whether a block of this time has no place in the cluster that is open.
    fn needs_cluster(&self, millis: i64) -> bool {
        self.cluster.is_empty() || (millis - self.cluster_start).abs() > MAX_CLUSTER_MILLIS
    }

    fn start_cluster(&mut self, millis: i64) -> io::Result<()> {
        self.flush_cluster()?;
        self.cluster_start = millis;
        self.cluster_position = self.position - self.segment_start;
        Ok(())
    }

    fn add_block(&mut self, track: u64, millis: i64, is_key: bool, data: &[u8]) -> io::Result<()> {
        let relative = i16::try_from(millis - self.cluster_start).map_err(|_| io::ErrorKind::InvalidInput)?;
        let mut block = vec![0x80 | track as u8];
        block.extend_from_slice(&relative.to_be_bytes());
        block.push(if is_key { KEY_FLAG } else { 0 });
        block.extend_from_slice(data);
        self.cluster.extend(element(ID_SIMPLE_BLOCK, &block));
        Ok(())
    }

    /// A packet of sound with so many samples of each channel.
    pub(super) fn write_sound(&mut self, data: &[u8], samples: u32) -> io::Result<()> {
        let track = self.sound.as_mut().ok_or(io::ErrorKind::InvalidInput)?;
        // the lead counts in the times of blocks, players take it off again
        let millis = track.millis(track.written);
        track.written += u64::from(samples);
        let end = track.millis(track.written.saturating_sub(u64::from(track.stream.lead)));
        if self.needs_cluster(millis) {
            self.start_cluster(millis)?;
        }
        self.add_block(SOUND_TRACK_NUMBER, millis, true, data)?;
        self.last_millis = self.last_millis.max(end);
        Ok(())
    }

    pub(super) fn write(&mut self, packet: &EncodedPacket) -> io::Result<()> {
        let millis = self.millis(packet.pts);
        if self.needs_cluster(millis) || (packet.key && millis - self.cluster_start >= MIN_CLUSTER_MILLIS) {
            self.start_cluster(millis)?;
            if packet.key {
                self.cues.push((millis, self.cluster_position));
            }
        } else if packet.key && self.sound.is_some() {
            // sound may have begun the cluster
            let is_found = self
                .cues
                .last()
                .is_some_and(|&(_, position)| position == self.cluster_position);
            if !is_found {
                self.cues.push((millis, self.cluster_position));
            }
        }
        self.add_block(TRACK_NUMBER, millis, packet.key, &packet.data)?;
        self.last_millis = self.last_millis.max(self.millis(packet.pts + 1));
        Ok(())
    }

    pub(super) fn finish(mut self) -> io::Result<W> {
        self.flush_cluster()?;
        let cues_position = self.position - self.segment_start;
        let points: Vec<u8> = self
            .cues
            .iter()
            .flat_map(|&(time, position)| {
                element(
                    ID_CUE_POINT,
                    &[
                        unsigned(ID_CUE_TIME, time as u64),
                        element(
                            ID_CUE_TRACK_POSITIONS,
                            &[
                                unsigned(ID_CUE_TRACK, TRACK_NUMBER),
                                unsigned(ID_CUE_CLUSTER_POSITION, position),
                            ]
                            .concat(),
                        ),
                    ]
                    .concat(),
                )
            })
            .collect();
        let cues = element(ID_CUES, &points);
        self.writer.write_all(&cues)?;
        let end = self.position + cues.len() as u64;
        self.writer.seek(SeekFrom::Start(self.cues_seek_at))?;
        self.writer.write_all(&cues_position.to_be_bytes())?;
        self.writer.seek(SeekFrom::Start(self.duration_at))?;
        self.writer.write_all(&(self.last_millis as f64).to_be_bytes())?;
        self.writer.seek(SeekFrom::Start(self.segment_size_at))?;
        self.writer.write_all(&size_bytes(end - self.segment_start, 8))?;
        self.writer.seek(SeekFrom::End(0))?;
        self.writer.flush()?;
        Ok(self.writer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::common::FrameDuration;

    #[test]
    fn the_seek_head_leads_to_the_tags() {
        let stream = VideoStream {
            codec: Codec::Mjpeg,
            width: 64,
            height: 48,
            frame_duration: FrameDuration::new(1, 25),
            codec_config: Vec::new(),
        };
        let file = |tags: &[(String, String)]| {
            let muxer = MkvMuxer::new(io::Cursor::new(Vec::new()), &stream, None, tags).unwrap();
            let start = muxer.segment_start as usize;
            (start, muxer.finish().unwrap().into_inner())
        };
        let find = |data: &[u8], wanted: &[u8]| data.windows(wanted.len()).position(|bytes| bytes == wanted);
        let (start, data) = file(&[("ARTIST".to_owned(), "somebody".to_owned())]);
        // the identifier in the seek head, then the element with the position
        let entry = find(&data, &ID_TAGS.to_be_bytes()).unwrap();
        let position = u64::from_be_bytes(data[entry + 7..entry + 15].try_into().unwrap()) as usize;
        assert_eq!(data[start + position..][..4], ID_TAGS.to_be_bytes());
        assert!(find(&data, b"ARTIST").unwrap() > start + position);
        assert!(find(&data, b"somebody").is_some());
        let (_, data) = file(&[]);
        assert_eq!(find(&data, &ID_TAGS.to_be_bytes()), None);
    }
}
