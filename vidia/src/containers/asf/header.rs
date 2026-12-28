//! Objects of ASF and the header made of them.

use std::time::Duration;

use super::super::fourcc::BitmapInfo;
#[cfg(feature = "convert")]
use super::story::{self, Labels};
#[cfg(feature = "convert")]
use crate::containers::convert::Story;
use crate::{
    error::{Error, Result},
    limits::Limits,
    media::{AudioCodec, Orientation, PixelAspect, TimeBase, Track, TrackKind, VideoCodec, VideoTrack},
    reader::ByteReader,
};

/// In front of the `BITMAPINFOHEADER`.
const VIDEO_HEADER: usize = 11;

pub(super) type Guid = [u8; 16];

/// Written as they are in files: the first three groups have the lowest byte first.
const fn guid(first: u32, second: u16, third: u16, rest: [u8; 8]) -> Guid {
    let (a, b, c, d) = (first.to_le_bytes(), second.to_le_bytes(), third.to_le_bytes(), rest);
    [
        a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7],
    ]
}

const HEADER: Guid = guid(
    0x75B2_2630,
    0x668E,
    0x11CF,
    [0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C],
);
const DATA: Guid = guid(
    0x75B2_2636,
    0x668E,
    0x11CF,
    [0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C],
);
const FILE_PROPERTIES: Guid = guid(
    0x8CAB_DCA1,
    0xA947,
    0x11CF,
    [0x8E, 0xE4, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65],
);
const STREAM_PROPERTIES: Guid = guid(
    0xB7DC_0791,
    0xA9B7,
    0x11CF,
    [0x8E, 0xE6, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65],
);
const HEADER_EXTENSION: Guid = guid(
    0x5FBF_03B5,
    0xA92E,
    0x11CF,
    [0x8E, 0xE3, 0x00, 0xC0, 0x0C, 0x20, 0x53, 0x65],
);
const EXTENDED_STREAM: Guid = guid(
    0x14E6_A5CB,
    0xC672,
    0x4332,
    [0x83, 0x99, 0xA9, 0x69, 0x52, 0x06, 0x5B, 0x5A],
);
const METADATA: Guid = guid(
    0xC5F8_CBEA,
    0x5BAF,
    0x4877,
    [0x84, 0x67, 0xAA, 0x8C, 0x44, 0xFA, 0x4C, 0xCA],
);
#[cfg(feature = "convert")]
const CONTENT_DESCRIPTION: Guid = guid(
    0x75B2_2633,
    0x668E,
    0x11CF,
    [0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C],
);
#[cfg(feature = "convert")]
const EXTENDED_DESCRIPTION: Guid = guid(
    0xD2D0_A440,
    0xE307,
    0x11D2,
    [0x97, 0xF0, 0x00, 0xA0, 0xC9, 0x5E, 0xA8, 0x50],
);
#[cfg(feature = "convert")]
const LANGUAGES: Guid = guid(
    0x7C43_46A9,
    0xEFE0,
    0x4BFC,
    [0xB2, 0x29, 0x39, 0x3E, 0xDE, 0x41, 0x5C, 0x85],
);
const ENCRYPTION: Guid = guid(
    0x2211_B3FB,
    0xBD23,
    0x11D2,
    [0xB4, 0xB7, 0x00, 0xA0, 0xC9, 0x55, 0xFC, 0x6E],
);
const EXTENDED_ENCRYPTION: Guid = guid(
    0x298A_E614,
    0x2622,
    0x4C17,
    [0xB9, 0x35, 0xDA, 0xE0, 0x7E, 0xE9, 0x28, 0x9C],
);
#[cfg(feature = "rewrite")]
pub(super) const SIMPLE_INDEX: Guid = guid(
    0x3300_0890,
    0xE5B1,
    0x11CF,
    [0x89, 0xF4, 0x00, 0xA0, 0xC9, 0x03, 0x49, 0xCB],
);
const VIDEO: Guid = guid(
    0xBC19_EFC0,
    0x5B4D,
    0x11CF,
    [0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B],
);
const AUDIO: Guid = guid(
    0xF869_9E40,
    0x5B4D,
    0x11CF,
    [0xA8, 0xFD, 0x00, 0x80, 0x5F, 0x5C, 0x44, 0x2B],
);

/// Identifier and size of an object.
pub(super) const OBJECT_HEADER: usize = size_of::<Guid>() + size_of::<u64>();
/// Number of objects and two bytes that never change, behind that of the header.
const HEADER_BODY: usize = OBJECT_HEADER + 6;
/// Identifier of the file, number of packets and two bytes.
pub(super) const DATA_BODY: usize = OBJECT_HEADER + size_of::<Guid>() + size_of::<u64>() + 2;
/// Where the number of packets is within the data object.
#[cfg(feature = "rewrite")]
pub(super) const DATA_COUNT_AT: usize = OBJECT_HEADER + size_of::<Guid>();
#[cfg(feature = "rewrite")]
pub(super) const OBJECT_SIZE_AT: usize = size_of::<Guid>();
/// Fields of the file properties from the start of their object on.
#[cfg(feature = "rewrite")]
pub(super) const FILE_ID_AT: usize = OBJECT_HEADER;
#[cfg(feature = "rewrite")]
pub(super) const FILE_SIZE_AT: usize = OBJECT_HEADER + size_of::<Guid>();
#[cfg(feature = "rewrite")]
pub(super) const FILE_COUNT_AT: usize = FILE_SIZE_AT + 2 * size_of::<u64>();
#[cfg(feature = "rewrite")]
pub(super) const FILE_PLAY_TIME_AT: usize = FILE_COUNT_AT + size_of::<u64>();
#[cfg(feature = "rewrite")]
pub(super) const FILE_SEND_TIME_AT: usize = FILE_PLAY_TIME_AT + size_of::<u64>();
#[cfg(feature = "rewrite")]
pub(super) const FILE_FLAGS_AT: usize = FILE_COUNT_AT + 4 * size_of::<u64>();
pub(super) const TICKS_PER_SECOND: f64 = 1e7;
pub(super) const TICKS_PER_MILLISECOND: u64 = 10_000;
pub(super) const MILLISECONDS: u32 = 1000;
const STREAM_NUMBER: u16 = 0x7F;

/// An object from its first byte on.
struct Object<'a> {
    id: Guid,
    start: usize,
    body: &'a [u8],
    size: u64,
}

/// Objects one behind the other until something does not fit any more. The last one may be cut.
fn objects(data: &[u8], mut position: usize) -> impl Iterator<Item = Object<'_>> {
    std::iter::from_fn(move || {
        let start = position;
        let mut header = ByteReader::new(data.get(start..)?, start as u64, "ASF object");
        let id = header.array().ok()?;
        let size = header.u64_le().ok()?;
        if size < OBJECT_HEADER as u64 {
            return None;
        }
        position = usize::try_from(size)
            .ok()
            .and_then(|size| start.checked_add(size))
            .unwrap_or(data.len());
        let body = data
            .get(start + OBJECT_HEADER..position.min(data.len()))
            .unwrap_or_default();
        Some(Object { id, start, body, size })
    })
}

/// Start of the object with the properties of the file.
#[cfg(feature = "rewrite")]
pub(super) fn find_file_properties(data: &[u8]) -> Option<usize> {
    objects(data, HEADER_BODY)
        .find(|object| object.id == FILE_PROPERTIES)
        .map(|object| object.start)
}

/// What the header says.
#[derive(Debug, Clone, Default)]
pub(super) struct Header {
    pub(super) tracks: Vec<Track>,
    pub(super) duration: Option<Duration>,
    /// Milliseconds that are added to all times.
    pub(super) preroll: i64,
    pub(super) packet_size: usize,
    /// `None` if the file was not finished.
    pub(super) packet_count: Option<u64>,
    pub(super) is_encrypted: bool,
    /// `WAVEFORMATEX` or `BITMAPINFOHEADER` by number of the stream.
    #[cfg(feature = "convert")]
    pub(super) formats: Vec<(u32, Vec<u8>)>,
    #[cfg(feature = "convert")]
    pub(super) story: Story,
    #[cfg(feature = "convert")]
    pub(super) labels: Labels,
    /// Sides of the samples by number of the stream.
    aspects: Vec<(u32, [u32; 2])>,
    /// Start of the data object.
    pub(super) data_start: usize,
    /// End of the packets, which may lie behind the end of a cut file.
    pub(super) data_end: usize,
    /// All in front of the packets, if it had to be put together from what was found in the file.
    #[cfg(feature = "rewrite")]
    pub(super) rebuilt: Option<Vec<u8>>,
}

impl Header {
    pub(super) fn parse(data: &[u8], limits: Limits) -> Result<Self> {
        let malformed = |what| Error::Malformed { what, offset: 0 };
        let mut parsed = Self::default();
        let header = objects(data, 0).next().filter(|object| object.id == HEADER);
        let header = header.ok_or_else(|| malformed("ASF header"))?;
        for object in objects(
            data.get(..OBJECT_HEADER + header.body.len()).unwrap_or(data),
            HEADER_BODY,
        ) {
            parsed.read(&object);
        }
        parsed.apply_aspects();
        if parsed.packet_size == 0 || parsed.packet_size as u64 > limits.max_packet_bytes {
            return Err(malformed("ASF file properties"));
        }
        let end = usize::try_from(header.size).unwrap_or(usize::MAX);
        let body = objects(data, end).find(|object| object.id == DATA);
        let body = body.ok_or(Error::Truncated {
            what: "ASF data",
            offset: data.len() as u64,
        })?;
        parsed.data_start = body.start;
        let count = body.body.get(size_of::<Guid>()..).and_then(<[u8]>::first_chunk::<8>);
        let is_finished = parsed.packet_count.is_some();
        parsed.packet_count = count
            .map(|&count| u64::from_le_bytes(count))
            .filter(|&count| is_finished && count > 0);
        let is_sized = body.size > DATA_BODY as u64;
        let end = usize::try_from(body.size)
            .ok()
            .and_then(|size| body.start.checked_add(size));
        parsed.data_end = end.filter(|_| is_sized).unwrap_or(data.len());
        Ok(parsed)
    }

    /// Puts a header together from the objects that are found in a file without its beginning.
    #[cfg(feature = "repair")]
    pub(super) fn recover(data: &[u8], limits: Limits, cancel: &crate::Cancel) -> Option<Self> {
        use crate::search::occurrences;

        /// The rest tells objects apart as well, and the first one may have lost its first bytes.
        const LOST: usize = 4;
        const MAX_CANDIDATES: usize = 64;
        const RESERVED: [u8; 2] = [1, 2];
        let data_start = occurrences(data, 0, &DATA, cancel).next()?;
        let front = data.get(..data_start)?;
        let mut objects = Vec::new();
        let mut count = 0_u32;
        for id in [FILE_PROPERTIES, STREAM_PROPERTIES, ENCRYPTION, EXTENDED_ENCRYPTION] {
            for found in occurrences(front, 0, id.get(LOST..)?, cancel).take(MAX_CANDIDATES) {
                let rest = front.get(found + id.len() - LOST..)?;
                let size = rest.first_chunk().map(|&size| u64::from_le_bytes(size));
                let length = size.and_then(|size| usize::try_from(size).ok()?.checked_sub(id.len()));
                if let Some(rest) = length.and_then(|length| rest.get(..length)) {
                    objects.extend_from_slice(&id);
                    objects.extend_from_slice(rest);
                    count += 1;
                }
            }
        }
        let mut rebuilt = HEADER.to_vec();
        rebuilt.extend_from_slice(&((HEADER_BODY + objects.len()) as u64).to_le_bytes());
        rebuilt.extend_from_slice(&count.to_le_bytes());
        rebuilt.extend_from_slice(&RESERVED);
        rebuilt.append(&mut objects);
        rebuilt.extend_from_slice(data.get(data_start..data_start.checked_add(DATA_BODY)?)?);
        let mut header = Self::parse(&rebuilt, limits).ok()?;
        header.data_end = if header.data_end == rebuilt.len() {
            data.len()
        } else {
            (header.data_end - header.data_start).saturating_add(data_start)
        };
        header.data_start = data_start;
        header.rebuilt = Some(rebuilt);
        (!header.tracks.is_empty()).then_some(header)
    }

    fn read(&mut self, object: &Object<'_>) {
        let reader = ByteReader::new(object.body, 0, "ASF object");
        // an object that is cut counts as missing
        let _ = match object.id {
            FILE_PROPERTIES => self.file_properties(reader),
            STREAM_PROPERTIES => self.stream_properties(reader),
            METADATA => self.metadata(reader),
            #[cfg(feature = "convert")]
            CONTENT_DESCRIPTION => story::read_description(&mut self.story, reader),
            #[cfg(feature = "convert")]
            EXTENDED_DESCRIPTION => story::read_extended_description(&mut self.story, reader),
            #[cfg(feature = "convert")]
            LANGUAGES => self.labels.read_languages(reader),
            HEADER_EXTENSION => {
                const EXTENSION_HEADER: usize = 22;
                for object in objects(object.body, EXTENSION_HEADER) {
                    if object.id == EXTENDED_STREAM {
                        let _ = self.extended_stream(ByteReader::new(object.body, 0, "ASF stream"));
                    } else {
                        self.read(&object);
                    }
                }
                Ok(())
            }
            ENCRYPTION | EXTENDED_ENCRYPTION => {
                self.is_encrypted = true;
                Ok(())
            }
            _ => Ok(()),
        };
    }

    fn file_properties(&mut self, mut reader: ByteReader<'_>) -> Result<()> {
        const BROADCAST: u32 = 1;
        reader.skip(size_of::<Guid>() + 2 * size_of::<u64>())?;
        let packets = reader.u64_le()?;
        let ticks = reader.u64_le()?;
        reader.skip(size_of::<u64>())?;
        let preroll = reader.u64_le()?;
        let is_broadcast = reader.u32_le()? & BROADCAST != 0;
        reader.skip(size_of::<u32>())?;
        self.packet_size = reader.u32_le()? as usize;
        self.preroll = i64::from(u32::try_from(preroll).unwrap_or(0));
        self.packet_count = (!is_broadcast).then_some(packets);
        let duration = (ticks / TICKS_PER_MILLISECOND)
            .checked_sub(preroll)
            .filter(|&duration| duration > 0);
        self.duration = duration.filter(|_| !is_broadcast).map(Duration::from_millis);
        Ok(())
    }

    fn stream_properties(&mut self, mut reader: ByteReader<'_>) -> Result<()> {
        let kind: Guid = reader.array()?;
        reader.skip(size_of::<Guid>() + size_of::<u64>())?;
        let length = reader.u32_le()? as usize;
        reader.skip(size_of::<u32>())?;
        let id = u32::from(reader.u16_le()? & STREAM_NUMBER);
        reader.skip(size_of::<u32>())?;
        let settings = reader.bytes(length)?;
        if self.tracks.iter().any(|track| track.id == id) {
            return Ok(());
        }
        #[cfg(feature = "convert")]
        if let Some(format) = settings.get(if kind == VIDEO { VIDEO_HEADER } else { 0 }..) {
            self.formats.push((id, format.to_vec()));
        }
        let (kind, codec_config) = match kind {
            VIDEO => video(settings).unwrap_or((TrackKind::Other, Vec::new())),
            AUDIO => audio(settings).unwrap_or((TrackKind::Other, Vec::new())),
            _ => (TrackKind::Other, Vec::new()),
        };
        self.tracks.push(Track {
            id,
            kind,
            time_base: TimeBase::new(1, MILLISECONDS),
            duration: None,
            packet_count: None,
            byte_count: None,
            nominal_frame_rate: None,
            codec_config,
        });
        Ok(())
    }

    /// Only the shape of samples is of interest.
    fn metadata(&mut self, mut reader: ByteReader<'_>) -> Result<()> {
        const NAMES: [&str; 2] = ["AspectRatioX", "AspectRatioY"];
        for _ in 0..reader.u16_le()? {
            reader.skip(size_of::<u16>())?;
            let id = u32::from(reader.u16_le()? & STREAM_NUMBER);
            let name_length = usize::from(reader.u16_le()?);
            reader.skip(size_of::<u16>())?;
            let length = reader.u32_le()? as usize;
            let (name, value) = (reader.bytes(name_length)?, reader.bytes(length)?);
            let name = name.as_chunks::<2>().0.iter().map(|unit| u16::from_le_bytes(*unit));
            let Some(side) = NAMES.iter().position(|known| {
                let known = known.encode_utf16().chain([0]);
                known.eq(name.clone())
            }) else {
                continue;
            };
            let value = value
                .iter()
                .rev()
                .fold(0_u32, |value, &byte| value << 8 | u32::from(byte));
            let index = self.aspects.iter().position(|&(stream, _)| stream == id);
            let index = index.unwrap_or_else(|| {
                self.aspects.push((id, [0; 2]));
                self.aspects.len() - 1
            });
            if let Some(place) = self.aspects.get_mut(index).and_then(|(_, sides)| sides.get_mut(side)) {
                *place = value;
            }
        }
        Ok(())
    }

    fn apply_aspects(&mut self) {
        for track in &mut self.tracks {
            let aspect = self.aspects.iter().find(|&&(id, _)| id == track.id || id == 0);
            if let (TrackKind::Video(video), Some(&(_, [width, height]))) = (&mut track.kind, aspect) {
                video.pixel_aspect = PixelAspect::new(width, height);
            }
        }
    }

    fn extended_stream(&mut self, mut reader: ByteReader<'_>) -> Result<()> {
        // times, rates and buffers
        reader.skip(12 * size_of::<u32>())?;
        let id = u32::from(reader.u16_le()? & STREAM_NUMBER);
        #[cfg(feature = "convert")]
        self.labels.add_language(id, reader.u16_le()?);
        #[cfg(not(feature = "convert"))]
        reader.skip(size_of::<u16>())?;
        let ticks = reader.u64_le()?;
        let (names, extensions) = (reader.u16_le()?, reader.u16_le()?);
        for _ in 0..names {
            reader.skip(size_of::<u16>())?;
            let length = usize::from(reader.u16_le()?);
            #[cfg(feature = "convert")]
            self.labels.add_name(id, reader.bytes(length)?);
            #[cfg(not(feature = "convert"))]
            reader.skip(length)?;
        }
        for _ in 0..extensions {
            reader.skip(size_of::<Guid>() + size_of::<u16>())?;
            let length = reader.u32_le()? as usize;
            reader.skip(length)?;
        }
        for object in objects(reader.rest(), 0) {
            self.read(&object);
        }
        if let Some(track) = self
            .tracks
            .iter_mut()
            .find(|track| track.id == id && track.video().is_some())
        {
            track.nominal_frame_rate = (ticks > 0).then(|| TICKS_PER_SECOND / ticks as f64);
        }
        Ok(())
    }
}

fn video(settings: &[u8]) -> Option<(TrackKind, Vec<u8>)> {
    /// Size of the picture, flags and the length of the rest.
    /// In front of the sequence header of the advanced profile.
    const FLAGS: usize = 1;
    let info = BitmapInfo::parse(settings.get(VIDEO_HEADER..)?)?;
    let config = if info.codec == VideoCodec::Vc1 {
        info.codec_config.get(FLAGS..).unwrap_or_default()
    } else {
        info.codec_config
    };
    let video = VideoTrack {
        codec: info.codec,
        width: info.width,
        height: info.height,
        orientation: Orientation::UPRIGHT,
        pixel_aspect: None,
        color: Default::default(),
        hdr: Default::default(),
        scanning: None,
    };
    Some((TrackKind::Video(video), config.to_vec()))
}

fn audio(settings: &[u8]) -> Option<(TrackKind, Vec<u8>)> {
    const MPEG: u16 = 0x50;
    const MP3: u16 = 0x55;
    let mut reader = ByteReader::new(settings, 0, "ASF sound");
    let tag = reader.u16_le().ok()?;
    let channels = reader.u16_le().ok()?;
    let sample_rate = reader.u32_le().ok()?;
    Some((
        TrackKind::Audio {
            codec: match tag {
                MPEG | MP3 => AudioCodec::MpegStream,
                _ => AudioCodec::Other,
            },
            sample_rate,
            channels,
        },
        Vec::new(),
    ))
}
