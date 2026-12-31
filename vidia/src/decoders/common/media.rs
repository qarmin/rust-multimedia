//! What containers and codecs exchange: tracks, packets and decoded frames.

use std::{borrow::Cow, fmt, time::Duration};

pub use crate::decoders::common::{
    hdr::{ContentLight, HdrInfo, MasteringScreen},
    orientation::{Orientation, Rotation},
    scanning::Scanning,
};

/// A rational number of seconds per tick.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeBase {
    pub numerator: u32,
    pub denominator: u32,
}

impl TimeBase {
    pub const fn new(numerator: u32, denominator: u32) -> Self {
        Self { numerator, denominator }
    }

    pub fn seconds(self, ticks: i64) -> f64 {
        ticks as f64 * f64::from(self.numerator) / f64::from(self.denominator.max(1))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum VideoCodec {
    H264,
    Hevc,
    Av1,
    Vp8,
    Vp9,
    Mpeg1,
    Mpeg2,
    Mpeg4Part2,
    H263,
    /// Sorenson H.263 of Flash, `FLV1`.
    Sorenson,
    Mjpeg,
    /// First version of the MPEG-4 of Microsoft, `MPG4`.
    MsMpeg4V1,
    /// `MP42`
    MsMpeg4V2,
    /// `MP43`, better known as `DivX 3`.
    MsMpeg4V3,
    /// Windows Media Video 7.
    Wmv1,
    /// Windows Media Video 8.
    Wmv2,
    /// Simple and main profile of VC-1, whose settings and size the container keeps.
    Wmv3,
    /// Advanced profile of VC-1.
    Vc1,
    /// Version 3.1.
    Vp3,
    Theora,
    Ffv1,
    /// 422 and 4444, not the RAW variants.
    Prores,
    /// VC-3, `DNxHR` included.
    Dnxhd,
    /// Of home video and `DVCPRO`.
    Dv,
    /// Recognized as video, but not a codec this library knows; holds the identifier of the container.
    Other([u8; 4]),
    /// Nobody can decode it without the key; holds the identifier that the container has for the codec inside.
    Encrypted([u8; 4]),
}

/// Shape of a sample as the relation of its width to its height, in lowest terms.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct PixelAspect {
    width: u32,
    height: u32,
}

impl VideoTrack {
    /// Shape of the samples of a picture of this track. The container knows better than the codec.
    pub fn pixel_aspect_of(&self, frame: &Frame) -> PixelAspect {
        let known = self.pixel_aspect.or(frame.pixel_aspect);
        known.unwrap_or(PixelAspect::SQUARE)
    }
}

impl PixelAspect {
    pub const SQUARE: Self = Self { width: 1, height: 1 };
    /// Beyond it a shape comes from a mistake or from damage.
    const MOST_UNEQUAL: u32 = 16;

    /// `None` when a side is zero, which most formats use for "not known", or when no video could look like that.
    pub const fn new(width: u32, height: u32) -> Option<Self> {
        if width == 0 || height == 0 {
            return None;
        }
        let too_wide = width.div_ceil(Self::MOST_UNEQUAL) > height;
        if too_wide || height.div_ceil(Self::MOST_UNEQUAL) > width {
            return None;
        }
        let (mut divisor, mut rest) = (width, height);
        while rest != 0 {
            (divisor, rest) = (rest, divisor % rest);
        }
        Some(Self {
            width: width / divisor,
            height: height / divisor,
        })
    }

    /// From the shape of the whole picture and its size in samples.
    pub fn of_display((across, down): (u32, u32), (width, height): (u32, u32)) -> Option<Self> {
        let (mut wide, mut high) = (
            u64::from(across) * u64::from(height),
            u64::from(down) * u64::from(width),
        );
        while wide.max(high) > u64::from(u32::MAX) {
            (wide, high) = (wide / 2, high / 2);
        }
        Self::new(wide as u32, high as u32)
    }

    /// `aspect_ratio_idc` as numbered in ITU-T H.273, table 7, which H.264, HEVC and MPEG-4 Part 2 share. 255 stands
    /// for a relation that follows, all other numbers without an entry for none.
    pub fn from_h273(code: u8) -> Option<Self> {
        const SHAPES: [(u32, u32); 16] = [
            (1, 1),
            (12, 11),
            (10, 11),
            (16, 11),
            (40, 33),
            (24, 11),
            (20, 11),
            (32, 11),
            (80, 33),
            (18, 11),
            (15, 11),
            (64, 33),
            (160, 99),
            (4, 3),
            (3, 2),
            (2, 1),
        ];
        let (width, height) = SHAPES.get(usize::from(code).checked_sub(1)?)?;
        Self::new(*width, *height)
    }

    /// From the VUI of H.264 and HEVC: `aspect_ratio_idc`, and the relation that counts when it is `Extended_SAR`.
    pub fn from_vui((code, relation): (u8, [u16; 2])) -> Option<Self> {
        const EXTENDED: u8 = 255;
        match code {
            EXTENDED => Self::new(relation[0].into(), relation[1].into()),
            code => Self::from_h273(code),
        }
    }

    pub const fn width(self) -> u32 {
        self.width
    }

    pub const fn height(self) -> u32 {
        self.height
    }

    /// The same sample in a picture that is turned.
    pub const fn turned(self, orientation: Orientation) -> Self {
        let (width, height) = orientation.size_of((self.width, self.height));
        Self { width, height }
    }

    /// Size to show a picture in. A shape within a hundredth of square ones, as programs that scale leave it behind
    /// (1281:1280), is not worth resampling the picture for a column more.
    pub fn shown_size(self, size: (u32, u32)) -> (u32, u32) {
        const PERCENT: u64 = 100;
        let difference = u64::from(self.width.abs_diff(self.height));
        if difference * PERCENT <= u64::from(self.width.max(self.height)) {
            size
        } else {
            self.on_screen(size)
        }
    }

    /// Size of a picture of this many samples on a screen with square ones. The side that is too short grows, so that
    /// nothing is lost.
    pub fn on_screen(self, (width, height): (u32, u32)) -> (u32, u32) {
        let scaled = |side: u32, by: u32, to: u32| {
            let (side, by, to) = (u64::from(side), u64::from(by), u64::from(to));
            u32::try_from((side * by + to / 2) / to).unwrap_or(u32::MAX)
        };
        if self.width > self.height {
            (scaled(width, self.width, self.height), height)
        } else {
            (width, scaled(height, self.height, self.width))
        }
    }
}

/// Sound is not decoded, but the packets of some codecs can be checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AudioCodec {
    Aac,
    /// AAC with a header on each frame (ADTS), whose frames need not match the packets.
    AacStream,
    /// AC-3 or E-AC-3
    Ac3,
    /// The same with frames that need not match the packets.
    Ac3Stream,
    /// The same behind a header of four bytes in each packet, as on DVDs.
    Ac3Dvd,
    Flac,
    /// The layers I to III of MPEG-1 and MPEG-2, among them MP3.
    Mpeg,
    /// The same with frames that need not match the packets.
    MpegStream,
    Opus,
    Vorbis,
    /// DTS and its extensions.
    Dts,
    Other,
}

impl fmt::Display for AudioCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Aac | Self::AacStream => "aac",
            Self::Ac3 | Self::Ac3Stream | Self::Ac3Dvd => "ac3",
            Self::Flac => "flac",
            Self::Mpeg | Self::MpegStream => "mpeg",
            Self::Opus => "opus",
            Self::Vorbis => "vorbis",
            Self::Dts => "dts",
            Self::Other => "other",
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoTrack {
    pub codec: VideoCodec,
    pub width: u32,
    pub height: u32,
    pub orientation: Orientation,
    /// As the container tells it, which counts more than what the [`Frame`] says.
    pub pixel_aspect: Option<PixelAspect>,
    /// As the container tells it. Decoders that this library opens already use it for what the stream leaves out.
    pub color: ColorInfo,
    /// As the container tells it; the stream may know more.
    pub hdr: HdrInfo,
    /// As the container tells it; the stream knows better.
    pub scanning: Option<Scanning>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackKind {
    Video(VideoTrack),
    Audio {
        codec: AudioCodec,
        sample_rate: u32,
        channels: u16,
    },
    Other,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    /// Number used by the container, matched by [`Packet::track`].
    pub id: u32,
    pub kind: TrackKind,
    pub time_base: TimeBase,
    /// Of all packets, also those that the container hides.
    pub duration: Option<Duration>,
    /// Without empty packets where AVI has more of them than others, to fill the time between pictures.
    pub packet_count: Option<u64>,
    /// Of all packets, for video tracks of containers whose index tells their sizes.
    pub byte_count: Option<u64>,
    /// Frames per second the container announces, when it does not count packets.
    pub nominal_frame_rate: Option<f64>,
    /// `avcC`, `hvcC`, `av1C`, `CodecPrivate` or whatever else the codec needs before the first packet.
    pub codec_config: Vec<u8>,
}

impl Track {
    pub const fn video(&self) -> Option<&VideoTrack> {
        match &self.kind {
            TrackKind::Video(video) => Some(video),
            _ => None,
        }
    }

    /// Average frames per second of a video track.
    pub fn frame_rate(&self) -> Option<f64> {
        self.video()?;
        let seconds = self.duration.map(|duration| duration.as_secs_f64());
        let counted = self.packet_count.zip(seconds.filter(|&seconds| seconds > 0.0));
        counted
            .map(|(packets, seconds)| packets as f64 / seconds)
            .or(self.nominal_frame_rate)
    }

    /// Bits per second of this track alone, where the index of the file tells them.
    pub fn bitrate(&self) -> Option<u64> {
        const BITS: f64 = 8.0;
        let seconds = self.duration?.as_secs_f64();
        let bits = self.byte_count? as f64 * BITS;
        (seconds > 0.0).then(|| (bits / seconds) as u64)
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct MediaInfo {
    /// From the start of the file until nothing is shown any more.
    pub duration: Option<Duration>,
    pub tracks: Vec<Track>,
}

/// One coded access unit as the container stores it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Packet<'a> {
    pub track: u32,
    /// Position of `data` in the file, so that a decoding error can be reported as a place in the file.
    pub offset: u64,
    /// Presentation time in ticks of the track, `None` when the container does not say.
    pub pts: Option<i64>,
    pub dts: Option<i64>,
    pub key: bool,
    /// Replaces [`Track::codec_config`] from this packet on, for tracks that change their parameters midway.
    pub new_config: Option<Vec<u8>>,
    pub data: Cow<'a, [u8]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Chroma {
    Monochrome,
    Yuv420,
    Yuv422,
    /// Chroma halved vertically only.
    Yuv440,
    Yuv444,
    /// One chroma sample for four columns, as in DV of 60 fields.
    Yuv411,
    /// One chroma sample for four columns and four rows.
    Yuv410,
}

impl Chroma {
    /// Columns and rows of luma for each sample of chroma; one of each for monochrome.
    pub const fn steps(self) -> (u32, u32) {
        match self {
            Self::Monochrome | Self::Yuv444 => (1, 1),
            Self::Yuv420 => (2, 2),
            Self::Yuv422 => (2, 1),
            Self::Yuv440 => (1, 2),
            Self::Yuv411 => (4, 1),
            Self::Yuv410 => (4, 4),
        }
    }

    /// Size of one chroma plane, rounded up as every codec here does; zero for monochrome.
    pub const fn plane_size(self, width: u32, height: u32) -> (u32, u32) {
        let (across, down) = self.steps();
        match self {
            Self::Monochrome => (0, 0),
            _ => (width.div_ceil(across), height.div_ceil(down)),
        }
    }
}

/// Coefficients that turn YUV into RGB.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Matrix {
    #[default]
    Unspecified,
    Bt601,
    Bt709,
    Bt2020,
    /// The planes are G, B and R.
    Identity,
}

/// What the samples mean. Numbers are those of ITU-T H.273, where [`UNKNOWN_COLOR`] stands for "not told".
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ColorInfo {
    pub full_range: bool,
    pub matrix: Matrix,
    /// Table 2: 1 is BT.709, 9 BT.2020.
    pub primaries: u8,
    /// Table 3: 1 is BT.709, 16 the PQ and 18 the HLG of high dynamic range.
    pub transfer: u8,
}

pub const UNKNOWN_COLOR: u8 = 2;

impl Default for ColorInfo {
    fn default() -> Self {
        Self::of_matrix(false, Matrix::Unspecified)
    }
}

impl ColorInfo {
    pub const fn of_matrix(full_range: bool, matrix: Matrix) -> Self {
        Self {
            full_range,
            matrix,
            primaries: UNKNOWN_COLOR,
            transfer: UNKNOWN_COLOR,
        }
    }

    /// Whether samples stand for light by PQ or HLG, which screens and players that do not know it show pale. They need at
    /// least 10 bits, or smooth areas show steps.
    pub const fn is_high_dynamic_range(self) -> bool {
        const PQ: u8 = 16;
        const HLG: u8 = 18;
        matches!(self.transfer, PQ | HLG)
    }

    /// From `colour_primaries`, `transfer_characteristics` and `matrix_coefficients`.
    pub const fn from_h273(full_range: bool, [primaries, transfer, matrix]: [u8; 3]) -> Self {
        let matrix = match matrix {
            0 => Matrix::Identity,
            1 => Matrix::Bt709,
            4..=7 => Matrix::Bt601,
            9 | 10 => Matrix::Bt2020,
            _ => Matrix::Unspecified,
        };
        /// Reserved, but what files write whose encoders did not know.
        const NOTHING: u8 = 0;
        const fn told(code: u8) -> u8 {
            if code == NOTHING { UNKNOWN_COLOR } else { code }
        }
        Self {
            full_range,
            matrix,
            primaries: told(primaries),
            transfer: told(transfer),
        }
    }

    /// `colour_primaries`, `transfer_characteristics` and `matrix_coefficients`, whose first two follow from the matrix
    /// when they are not told.
    pub const fn codes(self) -> [u8; 3] {
        const BT709: u8 = 1;
        const BT2020: u8 = 9;
        const BT601_MATRIX: u8 = 6;
        let [primaries, transfer, matrix] = match self.matrix {
            Matrix::Bt709 => [BT709; 3],
            Matrix::Bt601 => [UNKNOWN_COLOR, UNKNOWN_COLOR, BT601_MATRIX],
            Matrix::Bt2020 => [BT2020, UNKNOWN_COLOR, BT2020],
            Matrix::Unspecified | Matrix::Identity => [UNKNOWN_COLOR; 3],
        };
        [
            if self.primaries == UNKNOWN_COLOR {
                primaries
            } else {
                self.primaries
            },
            if self.transfer == UNKNOWN_COLOR {
                transfer
            } else {
                self.transfer
            },
            matrix,
        ]
    }

    /// What is not told here is taken from `other`: a stream counts more than its container.
    #[must_use]
    pub const fn or(self, other: Self) -> Self {
        let has_matrix = !matches!(self.matrix, Matrix::Unspecified);
        Self {
            full_range: self.full_range || (!has_matrix && other.full_range),
            // streams of RGB say so themselves
            matrix: match (self.matrix, other.matrix) {
                (Matrix::Unspecified, Matrix::Identity) => Matrix::Unspecified,
                (Matrix::Unspecified, matrix) | (matrix, _) => matrix,
            },
            primaries: if self.primaries == UNKNOWN_COLOR {
                other.primaries
            } else {
                self.primaries
            },
            transfer: if self.transfer == UNKNOWN_COLOR {
                other.transfer
            } else {
                self.transfer
            },
        }
    }
}

/// Samples without padding between rows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plane {
    U8(Vec<u8>),
    U16(Vec<u16>),
}

/// The part of a picture that could not be decoded. Something else is shown there, mostly the picture before.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LostBlocks {
    /// Of the square blocks that the picture is coded in, in samples of luma.
    pub side: u32,
    /// Number of the first one that is lost, counted row by row from the upper left corner of the coded picture. The damage in the
    /// file is in the data of this block or of one shortly before it.
    pub first: u32,
    pub count: u32,
    /// Blocks of the whole picture.
    pub total: u32,
}

/// A decoded picture, cropped to its display size.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub chroma: Chroma,
    pub bit_depth: u8,
    pub color: ColorInfo,
    /// As the stream tells it; [`VideoTrack::pixel_aspect`] counts more.
    pub pixel_aspect: Option<PixelAspect>,
    pub pts: Option<i64>,
    /// Part of this picture could not be decoded. Pictures predicted from it are not marked, but those of H.264 that lack
    /// samples because decoding began between two key pictures are.
    pub damaged: bool,
    /// How much of the picture is lost, where the decoder counts it: that of H.264 does. `None` also for pictures that are only
    /// `damaged` because they lack a reference, or in which all blocks could be read in spite of an error.
    pub lost_blocks: Option<LostBlocks>,
    pub planes: [Plane; 3],
    /// How much of the picture covers what is below it, for every sample of luma, from 0 to the largest number of `bit_depth`
    /// bits. `None` when it covers everything, as it does with nearly all videos.
    pub alpha: Option<Plane>,
}

impl Frame {
    /// All samples, plane after plane, 16 bit ones in little endian order: the layout of ffmpeg's planar formats.
    pub fn to_bytes(&self) -> Vec<u8> {
        self.planes.iter().fold(Vec::new(), |mut bytes, plane| {
            match plane {
                Plane::U8(samples) => bytes.extend_from_slice(samples),
                Plane::U16(samples) => bytes.extend(samples.iter().flat_map(|sample| sample.to_le_bytes())),
            }
            bytes
        })
    }

    /// The transparency for samples of `bit_depth` bits, from 8 to 16.
    pub fn alpha_at(&self, bit_depth: u8) -> Option<Plane> {
        let most = |bits: u8| (1_u32 << bits.clamp(1, 16)) - 1;
        let (old, new) = (most(self.bit_depth), most(bit_depth));
        let convert = |sample: u16| ((u32::from(sample).min(old) * new + old / 2) / old) as u16;
        let alpha = self.alpha.as_ref()?;
        if bit_depth == self.bit_depth {
            return Some(alpha.clone());
        }
        let samples: Vec<u16> = match alpha {
            Plane::U8(samples) => samples.iter().map(|&sample| convert(sample.into())).collect(),
            Plane::U16(samples) => samples.iter().map(|&sample| convert(sample)).collect(),
        };
        Some(if bit_depth > 8 {
            Plane::U16(samples)
        } else {
            Plane::U8(samples.into_iter().map(|sample| sample as u8).collect())
        })
    }

    /// The upper left part, no larger than the frame.
    pub fn cropped(mut self, width: u32, height: u32) -> Self {
        let (width, height) = (width.min(self.width), height.min(self.height));
        if (width, height) == (self.width, self.height) {
            return self;
        }
        let chroma = self.chroma;
        let sizes = |width, height| {
            let chroma_size = chroma.plane_size(width, height);
            [(width, height), chroma_size, chroma_size]
        };
        let (from, to) = (sizes(self.width, self.height), sizes(width, height));
        let luma = (from[0], to[0]);
        let planes = self.planes.iter_mut().zip(from.into_iter().zip(to));
        for (plane, ((stride, _), (columns, rows))) in planes.chain(self.alpha.as_mut().map(|alpha| (alpha, luma))) {
            match plane {
                Plane::U8(samples) => crop_plane(samples, stride, columns, rows),
                Plane::U16(samples) => crop_plane(samples, stride, columns, rows),
            }
        }
        (self.width, self.height) = (width, height);
        self
    }
}

fn crop_plane<T: Copy>(samples: &mut Vec<T>, stride: u32, columns: u32, rows: u32) {
    let (stride, columns, rows) = (stride as usize, columns as usize, rows as usize);
    if columns != stride {
        for row in 1..rows {
            let start = row * stride;
            if start + columns <= samples.len() {
                samples.copy_within(start..start + columns, row * columns);
            }
        }
    }
    samples.truncate(rows * columns);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn odd_sizes_round_chroma_up() {
        assert_eq!(Chroma::Yuv420.plane_size(5, 3), (3, 2));
        assert_eq!(Chroma::Yuv422.plane_size(5, 3), (3, 3));
        assert_eq!(Chroma::Yuv440.plane_size(5, 3), (5, 2));
        assert_eq!(Chroma::Yuv411.plane_size(5, 3), (2, 3));
        assert_eq!(Chroma::Yuv410.plane_size(9, 5), (3, 2));
        assert_eq!(Chroma::Monochrome.plane_size(5, 3), (0, 0));
    }

    #[test]
    fn a_cropped_frame_keeps_its_upper_left_part() {
        let plane = |width: u8, height: u8| (0..height).flat_map(|y| (0..width).map(move |x| 10 * y + x)).collect();
        let frame = Frame {
            width: 4,
            height: 4,
            chroma: Chroma::Yuv420,
            bit_depth: 8,
            color: ColorInfo::default(),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [Plane::U8(plane(4, 4)), Plane::U8(plane(2, 2)), Plane::U8(plane(2, 2))],
            alpha: None,
        };
        let small = frame.clone().cropped(2, 3);
        assert_eq!((small.width, small.height), (2, 3));
        assert_eq!(small.to_bytes(), [0, 1, 10, 11, 20, 21, 0, 10, 0, 10]);
        assert_eq!(frame.clone().cropped(9, 9), frame);
    }

    #[test]
    fn transparency_follows_the_depth_and_the_size() {
        let mut frame = Frame {
            width: 2,
            height: 2,
            chroma: Chroma::Monochrome,
            bit_depth: 10,
            color: ColorInfo::default(),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [vec![0; 4], Vec::new(), Vec::new()].map(Plane::U16),
            alpha: None,
        };
        assert_eq!(frame.alpha_at(8), None);
        frame.alpha = Some(Plane::U16(vec![0, 1023, 512, 1]));
        assert_eq!(frame.alpha_at(8), Some(Plane::U8(vec![0, 255, 128, 0])));
        assert_eq!(frame.alpha_at(16), Some(Plane::U16(vec![0, 65535, 32800, 64])));
        assert_eq!(frame.cropped(1, 2).alpha, Some(Plane::U16(vec![0, 512])));
    }

    #[test]
    fn shapes_of_samples() {
        let pal = PixelAspect::from_h273(4).unwrap();
        assert_eq!((pal.width(), pal.height()), (16, 11));
        assert_eq!(pal.on_screen((704, 576)), (1024, 576));
        assert_eq!(PixelAspect::new(4, 6), PixelAspect::new(2, 3));
        assert_eq!(PixelAspect::new(2, 3).unwrap().on_screen((100, 100)), (100, 150));
        assert_eq!(pal.shown_size((704, 576)), (1024, 576));
        let nearly = PixelAspect::new(1281, 1280).unwrap();
        assert_eq!(nearly.on_screen((640, 360)), (641, 360));
        assert_eq!(nearly.shown_size((640, 360)), (640, 360));
        assert_eq!(PixelAspect::of_display((16, 9), (1440, 1080)), PixelAspect::new(4, 3));
        assert_eq!(
            PixelAspect::of_display((1920, 1080), (1920, 1080)),
            Some(PixelAspect::SQUARE)
        );
        for (width, height) in [(0, 1), (1, 0), (1000, 1), (1, u32::MAX)] {
            assert_eq!(PixelAspect::new(width, height), None);
        }
        assert_eq!([0, 17, 255].map(PixelAspect::from_h273), [None; 3]);
    }

    #[test]
    fn time_base_converts_ticks() {
        assert!((TimeBase::new(1, 90_000).seconds(45_000) - 0.5).abs() < f64::EPSILON);
    }

    #[test]
    fn a_container_only_adds_what_the_stream_leaves_out() {
        let hdr = ColorInfo::from_h273(true, [9, 16, 9]);
        assert_eq!(ColorInfo::default().or(hdr), hdr);
        assert_eq!(hdr.or(ColorInfo::from_h273(false, [1; 3])), hdr);
        let matrix_only = ColorInfo::of_matrix(false, Matrix::Bt709);
        assert_eq!(matrix_only.or(hdr).codes(), [9, 16, 1]);
        assert!(!matrix_only.or(hdr).full_range);
        let rgb = ColorInfo::of_matrix(false, Matrix::Identity);
        assert_eq!(ColorInfo::default().or(rgb).matrix, Matrix::Unspecified);
        assert_eq!(
            ColorInfo::from_h273(false, [0, 0, 1]).codes(),
            [1; 3],
            "nothing told but the matrix"
        );
        assert_eq!(matrix_only.codes(), [1; 3]);
    }
}
