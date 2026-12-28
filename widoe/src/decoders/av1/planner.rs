//! Tells hardware how to decode the frames of a stream. The headers are read by the vendored decoder, without its
//! samples and threads.

use std::{collections::VecDeque, mem, sync::Arc};

use super::{
    aspect_of, chroma_of, config_obus, convert_error,
    headers::SLOTS,
    rav1d::{
        Rav1dError,
        getbits::GetBits,
        include::dav1d::headers::{
            DRav1d, Dav1dFrameHeader, Dav1dSequenceHeader, Rav1dFrameHeader, Rav1dFrameType, Rav1dSequenceHeader,
            Rav1dWarpedMotionType,
        },
        internal::Rav1dState,
        obu::{check_trailing_bits, parse_frame_hdr, parse_seq_hdr, parse_tile_hdr},
        warpmv::rav1d_get_shear_params,
    },
    units::{FRAME, FRAME_HEADER, REPEATED_FRAME_HEADER, SEQUENCE_HEADER, TILE_GROUP, Unit, Units},
};
use crate::decoders::common::{
    accelerated::{FrameShape, PicturePlanner, ShownPicture, Step},
    error::Result,
    limits::Limits,
    media::{Chroma, ColorInfo, Packet, PixelAspect},
};

/// As the decoder does it.
const IS_STRICT: bool = true;
const FORBIDDEN_BIT: u8 = 0x80;
const REFERENCES: usize = 7;

pub type SequenceHeader = DRav1d<Rav1dSequenceHeader, Dav1dSequenceHeader>;
pub type FrameHeader = DRav1d<Rav1dFrameHeader, Dav1dFrameHeader>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tile {
    pub row: u16,
    pub column: u16,
    pub data: Vec<u8>,
}

/// A frame to decode.
#[derive(Clone)]
pub struct FrameJob {
    pub surface: u32,
    pub sequence: Arc<SequenceHeader>,
    pub header: Arc<FrameHeader>,
    /// Surfaces of the stored frames.
    pub stored: [Option<u32>; SLOTS],
    /// Whether a reference has another size, not counting that a frame can be coded narrower than it is.
    pub scales_references: bool,
    /// Global motion that cannot be done by warping, by reference.
    pub has_wrong_warp: [bool; REFERENCES],
    /// Row after row.
    pub tiles: Vec<Tile>,
}

impl FrameJob {
    pub fn chroma(&self) -> Chroma {
        chroma_of(self.sequence.layout)
    }

    pub fn bit_depth(&self) -> u8 {
        bit_depth(&self.sequence)
    }

    pub fn size(&self) -> (u32, u32) {
        size(&self.header)
    }
}

fn bit_depth(sequence: &SequenceHeader) -> u8 {
    8 + 2 * sequence.hbd
}

/// After it was made as wide as it should be.
fn size(header: &Rav1dFrameHeader) -> (u32, u32) {
    let [_, width] = header.size.width;
    (width as u32, header.size.height as u32)
}

#[derive(Clone, Copy)]
struct Stored {
    surface: u32,
    size: (u32, u32),
    pixel_aspect: Option<PixelAspect>,
    is_key: bool,
    /// Whether a later header may ask to show it.
    is_showable: bool,
}

pub struct Av1Planner {
    limits: Limits,
    /// In use are the headers of the sequence, of the frame that is being read and of the stored frames.
    headers: Box<Rav1dState>,
    /// The layers that are decoded, `operating_point_idc`.
    layers: u16,
    stored: [Option<Stored>; SLOTS],
    /// Of the frame that is being read.
    tiles: Vec<Tile>,
    /// Sequence header of the container, read with the first packet.
    pending_config: Vec<u8>,
    steps: VecDeque<Step<FrameJob>>,
    /// Surfaces that were decoded into.
    used: Vec<u32>,
    next: u32,
}

impl Av1Planner {
    /// `config` is an `av1C` record or empty.
    pub fn new(config: &[u8], limits: Limits) -> Self {
        Self {
            limits,
            headers: Box::default(),
            layers: 0,
            stored: [None; SLOTS],
            tiles: Vec::new(),
            pending_config: config_obus(config).to_vec(),
            steps: VecDeque::new(),
            used: Vec::new(),
            next: 0,
        }
    }

    fn plan_units(&mut self, data: &[u8], pts: Option<i64>) -> Result<(), Rav1dError> {
        let mut units = Units::new(data);
        loop {
            let whole = units.rest();
            let Some((unit, payload)) = units.next() else { break };
            self.plan_unit(whole, unit, payload, pts)?;
        }
        if units.rest().is_empty() {
            Ok(())
        } else {
            Err(Rav1dError::Unit)
        }
    }

    /// `whole` begins with the header of the unit.
    fn plan_unit(&mut self, whole: &[u8], unit: Unit, payload: &[u8], pts: Option<i64>) -> Result<(), Rav1dError> {
        if whole.first().is_some_and(|first| first & FORBIDDEN_BIT != 0) {
            return Err(Rav1dError::Unit);
        }
        let extension = whole.get(1).filter(|_| unit.header > 1);
        let (temporal, spatial) = extension.map_or((0, 0), |byte| (byte >> 5, byte >> 3 & 3));
        let is_in = |place: u8| self.layers >> place & 1 == 1;
        let is_left_out = extension.is_some() && self.layers != 0 && !(is_in(temporal) && is_in(spatial + 8));
        match unit.kind {
            SEQUENCE_HEADER => self
                .read_sequence(payload)
                .map_err(|error| error.within(Rav1dError::SequenceHeader)),
            _ if is_left_out => Ok(()),
            REPEATED_FRAME_HEADER if self.headers.frame_hdr.is_some() => Ok(()),
            FRAME_HEADER | REPEATED_FRAME_HEADER | FRAME => {
                self.read_frame(payload, unit.kind == FRAME, (temporal, spatial), pts)
            }
            TILE_GROUP => self.read_tiles(&mut reader(payload)?, payload, pts),
            _ => Ok(()),
        }
    }

    fn read_sequence(&mut self, payload: &[u8]) -> Result<(), Rav1dError> {
        let bits = &mut reader(payload)?;
        let sequence = parse_seq_hdr(bits, IS_STRICT)?;
        if bits.has_error() != 0 {
            return Err(Rav1dError::InvalidArgument);
        }
        let [point, ..] = &sequence.operating_points;
        let has_spatial_layers = point.idc >> 8 > 1;
        if has_spatial_layers {
            return Err(Rav1dError::UnsupportedBitstream);
        }
        self.layers = point.idc;
        let headers = &mut *self.headers;
        let is_known = headers
            .seq_hdr
            .as_ref()
            .is_some_and(|known| sequence.eq_without_operating_parameter_info(known));
        if !is_known {
            headers.frame_hdr = None;
            for reference in &mut headers.refs {
                reference.p.p.frame_hdr = None;
            }
            self.stored = [None; SLOTS];
        }
        headers.seq_hdr = Some(Arc::new(DRav1d::from_rav1d(sequence)));
        Ok(())
    }

    fn read_frame(
        &mut self,
        payload: &[u8],
        has_tiles: bool,
        (temporal, spatial): (u8, u8),
        pts: Option<i64>,
    ) -> Result<(), Rav1dError> {
        self.headers.frame_hdr = None;
        self.tiles.clear();
        let sequence = self.headers.seq_hdr.clone().ok_or(Rav1dError::SequenceHeader)?;
        let in_header = |error: Rav1dError| error.within(Rav1dError::FrameHeader);
        let bits = &mut reader(payload).map_err(in_header)?;
        let header =
            parse_frame_hdr(IS_STRICT, &self.headers, &sequence, temporal, spatial, bits).map_err(in_header)?;
        let is_shown_again = header.show_existing_frame != 0;
        if !has_tiles {
            check_trailing_bits(bits, IS_STRICT).map_err(in_header)?;
        } else if is_shown_again {
            return Err(Rav1dError::FrameHeader);
        }
        if is_shown_again {
            return self.show_again(usize::from(header.existing_frame_idx), pts);
        }
        let (width, height) = size(&header);
        if self.limits.check_frame_size(width, height).is_err() {
            return Err(Rav1dError::OutOfRange);
        }
        self.headers.frame_hdr = Some(Arc::new(DRav1d::from_rav1d(header)));
        if has_tiles {
            bits.bytealign();
            self.read_tiles(bits, payload, pts)
        } else {
            Ok(())
        }
    }

    /// `bits` reads `payload` and is at the header of the group of tiles.
    fn read_tiles(&mut self, bits: &mut GetBits<'_>, payload: &[u8], pts: Option<i64>) -> Result<(), Rav1dError> {
        let header = self.headers.frame_hdr.clone().ok_or(Rav1dError::InvalidArgument)?;
        let tiling = &header.tiling;
        let group = parse_tile_hdr(tiling, bits);
        bits.bytealign();
        let columns = usize::from(tiling.cols);
        let count = columns * usize::from(tiling.rows);
        let (start, end) = (group.start as usize, group.end as usize);
        if bits.has_error() != 0 || start != self.tiles.len() || start > end || end >= count {
            return Err(Rav1dError::InvalidArgument);
        }
        let mut rest = payload.get(bits.byte_pos()..).unwrap_or_default();
        for index in start..=end {
            let size = if index == end {
                rest.len()
            } else {
                let size = take(&mut rest, usize::from(tiling.n_bytes))?;
                size.iter().rev().fold(0, |size, &byte| size << 8 | usize::from(byte)) + 1
            };
            let data = take(&mut rest, size)?;
            if data.is_empty() {
                return Err(Rav1dError::InvalidArgument);
            }
            self.tiles.push(Tile {
                row: (index / columns) as u16,
                column: (index % columns) as u16,
                data: data.to_vec(),
            });
        }
        if self.tiles.len() == count {
            self.finish_frame(&header, pts)
        } else {
            Ok(())
        }
    }

    fn finish_frame(&mut self, header: &Arc<FrameHeader>, pts: Option<i64>) -> Result<(), Rav1dError> {
        self.headers.frame_hdr = None;
        let tiles = mem::take(&mut self.tiles);
        let sequence = self.headers.seq_hdr.clone().ok_or(Rav1dError::InvalidArgument)?;
        let mut scales_references = false;
        if header.frame_type.is_inter_or_switch() {
            for slot in header.refidx {
                let stored = self.stored.get(slot as usize).copied().flatten();
                let stored = stored
                    .filter(|stored| is_usable(stored.size, header))
                    .ok_or(Rav1dError::Reference)?;
                scales_references |= stored.size != size(header);
            }
        }
        self.next = self.next.wrapping_add(1);
        let stored = Stored {
            surface: self.next,
            size: size(header),
            pixel_aspect: aspect_of(
                (header.size.render_width as u32, header.size.render_height as u32),
                size(header),
            ),
            is_key: header.frame_type == Rav1dFrameType::Key,
            is_showable: header.showable_frame != 0,
        };
        self.used.push(stored.surface);
        self.steps.push_back(Step::Decode(FrameJob {
            surface: stored.surface,
            sequence,
            header: Arc::clone(header),
            stored: self.stored.map(|stored| stored.map(|stored| stored.surface)),
            scales_references,
            has_wrong_warp: header
                .gmv
                .each_ref()
                .map(|motion| motion.r#type > Rav1dWarpedMotionType::Translation && rav1d_get_shear_params(motion)),
            tiles,
        }));
        for (index, (slot, reference)) in self.stored.iter_mut().zip(&mut self.headers.refs).enumerate() {
            if header.refresh_frame_flags >> index & 1 == 1 {
                *slot = Some(stored);
                reference.p.p.frame_hdr = Some(Arc::clone(header));
            }
        }
        if header.show_frame != 0 {
            self.show(stored, pts);
        }
        // not only behind the packet, which may bring more frames than there are surfaces
        self.release_unused();
        Ok(())
    }

    /// A key frame that is shown again is stored in all places, as if it had just been decoded.
    fn show_again(&mut self, slot: usize, pts: Option<i64>) -> Result<(), Rav1dError> {
        let stored = self.stored.get(slot).copied().flatten();
        let stored = stored
            .filter(|stored| stored.is_showable)
            .ok_or(Rav1dError::Reference)?;
        self.show(stored, pts);
        if stored.is_key {
            let header = self
                .headers
                .refs
                .get(slot)
                .and_then(|reference| reference.p.p.frame_hdr.clone());
            for reference in &mut self.headers.refs {
                reference.p.p.frame_hdr.clone_from(&header);
            }
            self.stored = [Some(Stored {
                is_showable: false,
                ..stored
            }); SLOTS];
        }
        Ok(())
    }

    fn show(&mut self, stored: Stored, pts: Option<i64>) {
        let Some(sequence) = &self.headers.seq_hdr else { return };
        let codes = [sequence.pri as u32, sequence.trc as u32, sequence.mtrx as u32];
        let (width, height) = stored.size;
        self.steps.push_back(Step::Show(ShownPicture {
            surface: stored.surface,
            shape: FrameShape {
                left: 0,
                top: 0,
                width,
                height,
                chroma: chroma_of(sequence.layout),
                bit_depth: bit_depth(sequence),
                color: ColorInfo::from_h273(
                    sequence.color_range.is_full(),
                    codes.map(|code| u8::try_from(code).unwrap_or(u8::MAX)),
                ),
                pixel_aspect: stored.pixel_aspect,
            },
            pts,
            damaged: false,
            only: None,
        }));
    }

    fn release_unused(&mut self) {
        let Self {
            stored, steps, used, ..
        } = self;
        used.retain(|&surface| {
            let is_stored = stored.iter().flatten().any(|stored| stored.surface == surface);
            if !is_stored {
                steps.push_back(Step::Release(surface));
            }
            is_stored
        });
    }
}

/// `GetBits` takes no empty data.
fn reader(payload: &[u8]) -> Result<GetBits<'_>, Rav1dError> {
    if payload.is_empty() {
        Err(Rav1dError::InvalidArgument)
    } else {
        Ok(GetBits::new(payload))
    }
}

fn take<'a>(rest: &mut &'a [u8], size: usize) -> Result<&'a [u8], Rav1dError> {
    let (part, behind) = rest.split_at_checked(size).ok_or(Rav1dError::InvalidArgument)?;
    *rest = behind;
    Ok(part)
}

/// Section 5.9.7: a reference is at most twice as large as the frame and at least a sixteenth of it.
fn is_usable((width, height): (u32, u32), header: &Rav1dFrameHeader) -> bool {
    let [coded_width, _] = header.size.width.map(|width| width as u32);
    let (_, coded_height) = size(header);
    2 * coded_width >= width && 2 * coded_height >= height && coded_width <= 16 * width && coded_height <= 16 * height
}

impl PicturePlanner for Av1Planner {
    type Job = FrameJob;

    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if let Some(config) = &packet.new_config {
            self.pending_config = config_obus(config).to_vec();
        }
        if packet.data.is_empty() {
            return Ok(());
        }
        let config = mem::take(&mut self.pending_config);
        let result = self
            .plan_units(&config, packet.pts)
            .and_then(|()| self.plan_units(&packet.data, packet.pts));
        self.release_unused();
        result.map_err(|error| convert_error(error, packet.offset))
    }

    fn next_step(&mut self) -> Option<Step<FrameJob>> {
        self.steps.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::decoders::common::error::Error;

    #[test]
    fn broken_units_are_reported() {
        let mut planner = Av1Planner::new(&[], Limits::default());
        let packet = |data: &'static [u8]| Packet {
            track: 0,
            offset: 7,
            pts: None,
            dts: None,
            key: true,
            new_config: None,
            data: data.into(),
        };
        let is_malformed = |result| matches!(result, Err(Error::Malformed { offset: 7, .. }));
        // a frame without a sequence header, tiles without a frame, a unit longer than the packet
        for data in [&[0x32, 1, 0x10][..], &[0x22, 1, 0], &[0x32, 9, 0]] {
            assert!(is_malformed(planner.send(&packet(data))));
            assert!(planner.next_step().is_none());
        }
        // only a temporal delimiter
        planner.send(&packet(&[0x12, 0])).unwrap();
    }

    #[test]
    fn references_have_a_limited_size() {
        let mut header = Rav1dFrameHeader::default();
        header.size.width = [320, 640];
        header.size.height = 360;
        assert!(is_usable((640, 720), &header));
        assert!(!is_usable((641, 720), &header));
        assert!(!is_usable((640, 721), &header));
        assert!(is_usable((20, 23), &header));
        assert!(!is_usable((19, 23), &header));
        assert!(!is_usable((20, 22), &header));
    }
}
