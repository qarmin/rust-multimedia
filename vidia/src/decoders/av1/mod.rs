//! AV1 on top of the vendored `rav1d`.

extern crate alloc;

#[macro_use]
mod simd;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
#[path = "../../../vendor/rav1d/mod.rs"]
#[rustfmt::skip]
mod rav1d;
mod headers;
mod links;
mod planner;
#[cfg(all(feature = "repair", feature = "mp4"))]
mod search;
mod units;

use std::collections::VecDeque;

use headers::Sequence;
pub use links::Av1Follower;
pub use planner::{Av1Planner, FrameHeader, FrameJob, SequenceHeader, Tile};
/// Only written out by tests of drivers.
#[cfg(test)]
pub use rav1d::include::dav1d::headers::Rav1dFrameHeader as FrameSyntax;
/// Types of the fields of [`FrameHeader`] and [`SequenceHeader`].
pub use rav1d::include::dav1d::headers::{
    Rav1dFilterMode as FilterMode, Rav1dFrameType as FrameType, Rav1dRestorationType as RestorationType,
    Rav1dSegmentationDataSet as SegmentData,
};
use rav1d::{
    Rav1dError,
    include::dav1d::headers::Rav1dPixelLayout,
    rust_api::{Decoder, Picture, PlanarImageComponent, Settings},
};
#[cfg(all(feature = "repair", feature = "mp4"))]
pub use search::find_temporal_units;
use units::{FRAME, FRAME_HEADER, SEQUENCE_HEADER, Units};
pub use units::{Unit, read_leb128};

use crate::decoders::common::{
    VideoDecoder,
    error::{Error, Result},
    limits::Limits,
    links::Need,
    media::{Chroma, ColorInfo, Frame, Packet, PixelAspect, Plane},
};

/// Bytes of an `av1C` record before the OBUs in it.
const CONFIG_HEAD: usize = 4;
/// First byte of an `av1C` record: marker bit and version 1.
const CONFIG_MARKER: u8 = 0x81;

/// More hardly find work in one picture.
const MAX_THREADS: usize = 16;

/// The step between two values of a coefficient other than the first one of its block, by `base_q_idx`, for samples of 8 bits.
pub fn step_of_ac(index: u8) -> u16 {
    let steps = rav1d::dequant_tables::DAV1D_DQ_TBL[0].get(usize::from(index));
    steps.map_or(0, |&[_, ac]| ac)
}

/// Whether a packet has a sequence header and its first frame is a shown key frame, which refreshes all references.
pub fn starts_with_key_frame(data: &[u8]) -> bool {
    /// `show_existing_frame` and `frame_type` clear, `show_frame` set.
    const SHOWN_KEY_FRAME: u8 = 0b0001;
    const REDUCED_STILL_PICTURE_BIT: u8 = 1 << 3;
    let mut sequence = None;
    for (unit, payload) in Units::new(data) {
        match unit.kind {
            SEQUENCE_HEADER => sequence = payload.first(),
            FRAME_HEADER | FRAME => {
                let is_still = sequence.is_some_and(|first| first & REDUCED_STILL_PICTURE_BIT != 0);
                let is_shown_key = payload.first().is_some_and(|first| first >> 4 == SHOWN_KEY_FRAME);
                return sequence.is_some() && (is_still || is_shown_key);
            }
            _ => {}
        }
    }
    false
}

/// Size of the picture from the first sequence header, zero when it cannot be read.
pub fn picture_size(data: &[u8]) -> Option<(u32, u32)> {
    let (_, payload) = Units::new(data).find(|(unit, _)| unit.kind == SEQUENCE_HEADER)?;
    Some(Sequence::parse(payload).map_or((0, 0), |sequence| sequence.size))
}

pub struct Av1Decoder {
    inner: Decoder,
    settings: Settings,
    has_begun: bool,
    /// Their samples are copied only when somebody asks for them.
    ready: VecDeque<Picture>,
    /// Sequence header of the container, sent with the first packet.
    pending_config: Vec<u8>,
}

impl Av1Decoder {
    pub fn new(config: &[u8], limits: Limits) -> Result<Self> {
        let mut settings = Settings::new();
        settings.set_n_threads(1);
        settings.set_max_frame_delay(1);
        settings.set_all_layers(false);
        settings.set_strict_std_compliance(true);
        settings.set_frame_size_limit(u32::try_from(limits.max_pixels).unwrap_or(u32::MAX));
        Ok(Self {
            inner: Decoder::with_settings(&settings).map_err(|error| convert_error(error, 0))?,
            settings,
            has_begun: false,
            ready: VecDeque::new(),
            pending_config: config_obus(config).to_vec(),
        })
    }

    /// Settings cannot change after the first packet.
    fn apply_settings(&mut self) {
        if !self.has_begun
            && let Ok(decoder) = Decoder::with_settings(&self.settings)
        {
            self.inner = decoder;
        }
    }

    /// Takes the finished pictures. Errors in here belong to the data sent last.
    fn collect(&mut self) -> Result<(), Rav1dError> {
        loop {
            match self.inner.get_picture() {
                Ok(picture) => self.ready.push_back(picture),
                Err(Rav1dError::TryAgain) => return Ok(()),
                Err(error) => return Err(error),
            }
        }
    }

    fn decode(&mut self, data: Vec<u8>, pts: Option<i64>) -> Result<(), Rav1dError> {
        let mut steps = data.len();
        let mut result = self.inner.send_data(data.into_boxed_slice(), None, pts, None);
        while matches!(result, Err(Rav1dError::TryAgain)) && steps > 0 {
            self.collect()?;
            result = self.inner.send_pending_data();
            steps -= 1;
        }
        let collected = self.collect();
        result.and(collected)
    }
}

impl VideoDecoder for Av1Decoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        self.send_needed(packet, &[])
    }

    fn send_needed(&mut self, packet: &Packet<'_>, needs: &[Need]) -> Result<()> {
        if let Some(config) = &packet.new_config {
            self.pending_config = config_obus(config).to_vec();
        }
        if packet.data.is_empty() {
            return Ok(());
        }
        self.has_begun = true;
        let mut data = std::mem::take(&mut self.pending_config);
        if needs.iter().all(|&need| need == Need::Everything) {
            data.extend_from_slice(&packet.data);
        } else {
            links::append_needed(&packet.data, needs, &mut data);
        }
        if data.is_empty() {
            return Ok(());
        }
        self.decode(data, packet.pts)
            .map_err(|error| convert_error(error, packet.offset))
    }

    fn receive(&mut self) -> Option<Frame> {
        std::iter::from_fn(|| self.ready.pop_front()).find_map(|picture| convert_picture(&picture))
    }

    fn skip(&mut self) -> bool {
        self.ready.pop_front().is_some()
    }

    fn flush(&mut self) -> Result<()> {
        self.collect().map_err(|error| convert_error(error, 0))
    }

    fn only_check(&mut self) {
        self.settings.set_has_samples(false);
        self.settings.set_apply_grain(false);
        self.apply_settings();
    }

    /// Has an effect only before the first packet.
    fn set_threads(&mut self, count: usize) {
        self.settings.set_n_threads(count.clamp(1, MAX_THREADS) as u32);
        self.apply_settings();
    }
}

fn config_obus(config: &[u8]) -> &[u8] {
    match config {
        [CONFIG_MARKER, ..] => config.get(CONFIG_HEAD..).unwrap_or_default(),
        _ => &[],
    }
}

fn convert_error(error: Rav1dError, offset: u64) -> Error {
    match error {
        Rav1dError::UnsupportedBitstream => Error::Unsupported("AV1 stream feature".to_owned()),
        Rav1dError::OutOfRange => Error::Unsupported("AV1 frame size above the limits".to_owned()),
        Rav1dError::OutOfMemory => Error::Unsupported("AV1 frame that does not fit into memory".to_owned()),
        _ => Error::Malformed {
            what: match error {
                Rav1dError::Unit => "AV1 unit",
                Rav1dError::SequenceHeader => "AV1 sequence header",
                Rav1dError::FrameHeader => "AV1 frame header",
                Rav1dError::Reference => "AV1 reference picture",
                Rav1dError::InvalidArgument => "AV1 tile",
                _ => "AV1 data",
            },
            offset,
        },
    }
}

const fn chroma_of(layout: Rav1dPixelLayout) -> Chroma {
    match layout {
        Rav1dPixelLayout::I400 => Chroma::Monochrome,
        Rav1dPixelLayout::I420 => Chroma::Yuv420,
        Rav1dPixelLayout::I422 => Chroma::Yuv422,
        Rav1dPixelLayout::I444 => Chroma::Yuv444,
    }
}

/// Shape of the samples of a picture that is to be shown in another size, `None` for a size of the same shape: encoders
/// that code smaller pictures for a while state the usual size, which rounding makes a little different.
fn aspect_of(render: (u32, u32), (width, height): (u32, u32)) -> Option<PixelAspect> {
    let across = u64::from(render.0) * u64::from(height);
    let down = u64::from(render.1) * u64::from(width);
    let rounding = render.0.max(render.1).max(width).max(height);
    (across.abs_diff(down) > u64::from(rounding))
        .then(|| PixelAspect::of_display(render, (width, height)))
        .flatten()
}

fn convert_picture(picture: &Picture) -> Option<Frame> {
    let chroma = chroma_of(picture.pixel_layout());
    let (width, height) = (picture.width(), picture.height());
    let bit_depth = u8::try_from(picture.bit_depth()).ok()?;
    let plane = |component, (width, height): (u32, u32)| {
        if width == 0 {
            return Some(Plane::U8(Vec::new()));
        }
        let stride = picture.stride(component) as usize;
        let rows = picture.plane(component);
        let rows = rows.chunks(stride).take(height as usize);
        let width = width as usize;
        if bit_depth == 8 {
            let mut samples = Vec::with_capacity(width * height as usize);
            for row in rows {
                samples.extend_from_slice(row.get(..width)?);
            }
            Some(Plane::U8(samples))
        } else {
            let mut samples = Vec::with_capacity(width * height as usize);
            for row in rows {
                let (row, _) = row.as_chunks::<2>();
                samples.extend(row.get(..width)?.iter().map(|&sample| u16::from_le_bytes(sample)));
            }
            Some(Plane::U16(samples))
        }
    };
    let chroma_size = chroma.plane_size(width, height);
    Some(Frame {
        width,
        height,
        chroma,
        bit_depth,
        color: ColorInfo::from_h273(picture.color_range_is_full(), picture.color_codes()),
        pixel_aspect: aspect_of(picture.render_size(), (width, height)),
        pts: picture.timestamp(),
        damaged: false,
        lost_blocks: None,
        planes: [
            plane(PlanarImageComponent::Y, (width, height))?,
            plane(PlanarImageComponent::U, chroma_size)?,
            plane(PlanarImageComponent::V, chroma_size)?,
        ],
        alpha: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_another_shape_counts() {
        assert_eq!(aspect_of((1920, 1080), (1920, 1080)), None);
        assert_eq!(aspect_of((1920, 1080), (1280, 720)), None);
        assert_eq!(aspect_of((1920, 1080), (853, 480)), None);
        assert_eq!(aspect_of((1920, 1080), (1440, 1080)), PixelAspect::new(4, 3));
        assert_eq!(aspect_of((1, 1080), (1920, 1080)), None);
    }

    #[test]
    fn errors_name_the_damaged_part() {
        const DELIMITER: [u8; 2] = [0x12, 0];
        let cases: [(&[u8], &str); 4] = [
            (&[0x92, 0], "AV1 unit"),
            // larger than the packet
            (&[0x0A, 5, 0], "AV1 unit"),
            (&[0x0A, 1, 0], "AV1 sequence header"),
            // a frame without one
            (&[0x32, 1, 0x10], "AV1 sequence header"),
        ];
        for (unit, wanted) in cases {
            let mut decoder = Av1Decoder::new(&[], Limits::default()).unwrap();
            let packet = Packet {
                track: 1,
                offset: 7,
                pts: Some(0),
                dts: Some(0),
                key: true,
                new_config: None,
                data: [&DELIMITER[..], unit].concat().into(),
            };
            let error = decoder.send(&packet).unwrap_err();
            assert!(
                matches!(error, Error::Malformed { what, offset: 7 } if what == wanted),
                "{error}, not {wanted}"
            );
        }
    }

    #[test]
    fn finds_key_frames_behind_the_sequence_header() {
        const DELIMITER: [u8; 2] = [0x12, 0];
        const SEQUENCE: [u8; 3] = [0x0A, 1, 0];
        let packet = |parts: &[&[u8]]| parts.concat();
        assert!(starts_with_key_frame(&packet(&[
            &DELIMITER,
            &SEQUENCE,
            &[0x32, 1, 0x10]
        ])));
        assert!(!starts_with_key_frame(&packet(&[&DELIMITER, &[0x32, 1, 0x10]])));
        assert!(!starts_with_key_frame(&packet(&[
            &DELIMITER,
            &SEQUENCE,
            &[0x32, 1, 0x30]
        ])));
        assert!(!starts_with_key_frame(&[0x0A, 0xFF]));
    }
}
