//! MPEG-4 Part 2 decoder (`DivX`, Xvid) written from ISO/IEC 14496-2: rectangular 4:2:0 video of the Simple and Advanced
//! Simple profiles.

#![expect(
    clippy::indexing_slicing,
    reason = "all indices follow from the picture size and from tables; a mistake is caught by `Guarded`"
)]

mod block;
mod compensation;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod gmc;
#[cfg(feature = "h263")]
mod h263;
mod header;
#[cfg(feature = "msmpeg4")]
mod microsoft;
mod motion;
mod packets;
mod partitions;
mod rate;
mod tables;
mod vop;

use std::sync::LazyLock;

#[cfg(feature = "h263")]
pub use h263::{
    Dialect, H263Decoder, is_sorenson_disposable, starts_with_h263_key_frame, starts_with_sorenson_key_frame,
};
use header::{Layer, Refusal, Vop, VopKind};
#[cfg(feature = "msmpeg4")]
pub use microsoft::{MicrosoftDecoder, Version, starts_with_key_frame as starts_with_microsoft_key_frame};
use motion::Distances;
pub use rate::frame_rate;
use vop::{Picture, References, Tables, decode, end_of_picture};

use crate::decoders::common::{
    Shade, VideoDecoder,
    blocks::{bits::BitReader, has_foreign_start, order::Order, picture::to_frame, sections},
    error::{Error, Result},
    limits::Limits,
    media::{Chroma, ColorInfo, Frame, Packet, UNKNOWN_COLOR},
};

static TABLES: LazyLock<Tables> = LazyLock::new(Tables::new);

/// Longest picture that may have no data but a time.
const PLACEHOLDER_BYTES: usize = 6;
/// First bits of a picture of baseline H.263, which MPEG-4 streams may contain instead of their own.
const SHORT_HEADER: u32 = 0b10_0000;
const SHORT_HEADER_BITS: u32 = 22;
/// AVI files mark a picture that repeats the last one with a packet of at most one byte.
const REPEAT_MARK_BYTES: usize = 1;

const MAX_TIME_BITS: u32 = 16;

const FIRST_LAYER: u8 = 0x20;
const LAST_LAYER: u8 = 0x2F;
const SEQUENCE: u8 = 0xB0;
const SEQUENCE_END: u8 = 0xB1;
const USER_DATA: u8 = 0xB2;
const GROUP: u8 = 0xB3;
const VISUAL_OBJECT: u8 = 0xB5;
const PICTURE: u8 = 0xB6;

/// Kinds of the pictures in a packet. Those without content are left out.
fn kinds(data: &[u8]) -> impl Iterator<Item = VopKind> {
    let pictures = sections(data).filter(|&(_, code, body)| code == PICTURE && !is_empty_picture(body));
    pictures.filter_map(|(_, _, body)| Some(VopKind::of(*body.first()?)))
}

/// Whether a picture ends behind its time. Only the settings of the layer tell how many bits that has, and AVI files keep them in their first packet, so any number that leads to the end will do. Coded pictures are longer than that, unless a second has less than about ten ticks.
fn is_empty_picture(body: &[u8]) -> bool {
    const KIND_BITS: u32 = 2;
    /// A zero behind the seconds, and a marker.
    const SECONDS_END_BITS: u32 = 2;
    /// Another marker, and that the picture is not coded.
    const NOT_CODED: u64 = 0b10;
    const NOT_CODED_BITS: u32 = 2;
    const LONGEST_STUFFING: u32 = 8;
    if body.len() > PLACEHOLDER_BYTES {
        return false;
    }
    let Some(last) = body.iter().rposition(|&byte| byte != 0) else {
        return true;
    };
    let bits = body[..=last].iter().fold(0, |bits, &byte| bits << 8 | u64::from(byte));
    let written = (last as u32 + 1) * 8;
    let seconds = (bits << (u64::BITS - written) << KIND_BITS).leading_ones();
    // a zero and ones up to the end of a byte
    let stuffing = bits.trailing_ones() + 1;
    let other = KIND_BITS + seconds + SECONDS_END_BITS + NOT_CODED_BITS + stuffing;
    let Some(time_bits) = written.checked_sub(other) else {
        // cut off in its time
        return true;
    };
    time_bits <= MAX_TIME_BITS && stuffing <= LONGEST_STUFFING && bits >> stuffing & 0b11 == NOT_CODED
}

/// Size of the picture if this is the header of a layer, the start code left out.
pub fn picture_size(unit: &[u8]) -> Option<(u32, u32)> {
    let (0x20..=0x2F, body) = unit.split_first()? else {
        return None;
    };
    let layer = Layer::parse(&mut BitReader::new(body), 1);
    Some(layer.map_or((0, 0), |layer| (layer.width, layer.height)))
}

pub fn starts_with_key_frame(data: &[u8]) -> bool {
    #[cfg(feature = "h263")]
    if starts_with_h263_key_frame(data) {
        return true;
    }
    kinds(data).next() == Some(VopKind::Intra)
}

pub fn is_bidirectional(data: &[u8]) -> bool {
    let mut kinds = kinds(data).peekable();
    kinds.peek().is_some() && kinds.all(|kind| kind == VopKind::Bidirectional)
}

/// The packet up to the bidirectional picture that lies in it behind another one, as AVI files pack them.
pub fn without_packed_picture(data: &[u8]) -> Option<&[u8]> {
    let (at, _, body) = sections(data).filter(|&(_, code, _)| code == PICTURE).nth(1)?;
    let is_bidirectional = VopKind::of(*body.first()?) == VopKind::Bidirectional;
    data.get(..at).filter(|_| is_bidirectional)
}

/// The same data without the note of `DivX` that pictures are packed, `None` when there is no such note.
pub fn without_packing_note(data: &[u8]) -> Option<Vec<u8>> {
    const PROGRAM: &[u8] = b"DivX";
    const PACKED: u8 = b'p';
    const NOT_PACKED: u8 = b'n';
    let (at, _, body) = sections(data).find(|&(_, code, body)| code == USER_DATA && body.starts_with(PROGRAM))?;
    let last = body.iter().rposition(|&byte| byte != 0)?;
    let mut changed = data.to_vec();
    let note = changed.get_mut(at + START_CODE + last)?;
    (*note == PACKED).then(|| *note = NOT_PACKED)?;
    Some(changed)
}

/// Whether the packet has only a picture without content, which stands for one that was packed with an earlier one.
pub fn is_placeholder(data: &[u8]) -> bool {
    sections(data).any(|(_, code, _)| code == PICTURE) && kinds(data).next().is_none()
}

/// Everything before the first picture if the settings of a layer are there.
pub fn headers(data: &[u8]) -> Option<&[u8]> {
    let mut has_layer = false;
    let mut end = data.len();
    for (at, code, _) in sections(data) {
        match code {
            FIRST_LAYER..=LAST_LAYER => has_layer = true,
            PICTURE => {
                end = at;
                break;
            }
            _ => {}
        }
    }
    data.get(..end).filter(|_| has_layer)
}

/// Times of the pictures, in ticks.
#[derive(Default)]
struct Clock {
    /// Whole seconds of the last two reference pictures.
    seconds: [i64; 2],
    /// Times of the last two reference pictures.
    references: [i64; 2],
    /// Time between two frames, from the first bidirectional picture.
    frame: Option<i64>,
}

impl Clock {
    /// Reads the time of a group of pictures.
    fn read_group(&mut self, bits: &mut BitReader<'_>) {
        let hours = bits.read(5);
        let minutes = bits.read(6);
        bits.skip(1);
        self.seconds[1] = i64::from((hours * 60 + minutes) * 60 + bits.read(6));
    }

    fn add_reference(&mut self, vop: &Vop, resolution: i64) {
        let seconds = self.seconds[1] + i64::from(vop.seconds);
        self.seconds = [self.seconds[1], seconds];
        self.references = [self.references[1], seconds * resolution + i64::from(vop.ticks)];
    }

    fn distances(&mut self, vop: &Vop, resolution: i64) -> Distances {
        let time = (self.seconds[0] + i64::from(vop.seconds)) * resolution + i64::from(vop.ticks);
        let [past, future] = self.references;
        let to_this = time - past;
        let frame = *self.frame.get_or_insert(to_this.max(1));
        let in_frames = |time: i64| (time + frame / 2).div_euclid(frame);
        let fields = [time, future].map(|time| 2 * (in_frames(time) - in_frames(past)));
        Distances {
            frames: [to_this as i32, (future - past) as i32],
            fields: fields.map(|distance| distance as i32),
            top_field_first: vop.top_field_first,
        }
    }
}

const START_CODE: usize = 4;

/// The last byte has at least one bit of stuffing.
const fn end_of_section(offset: u64, bits: usize) -> u64 {
    offset + (START_CODE + bits / 8 + 1) as u64
}

pub struct Mpeg4Decoder {
    limits: Limits,
    object_version: u32,
    color: ColorInfo,
    layer: Option<Layer>,
    /// What the container says, zeros when it says nothing.
    container_size: (u32, u32),
    /// A layer as its header describes it, and as its pictures were written instead.
    foreign: Option<(Layer, Layer)>,
    clock: Clock,
    /// Past and future reference.
    references: [Option<Picture>; 2],
    order: Order,
    /// Of the last picture, `None` when it is damaged.
    end: Option<u64>,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
    /// See [`VideoDecoder::shade_unknown`].
    unknown: Option<Shade>,
    /// Takes over when the stream holds pictures of H.263.
    #[cfg(feature = "h263")]
    short: Option<H263Decoder>,
}

fn convert(refusal: Refusal, offset: u64) -> Error {
    match refusal {
        Refusal::Malformed(what) => Error::Malformed { what, offset },
        Refusal::Unsupported(what) => Error::Unsupported(format!("MPEG-4 {what}")),
    }
}

impl Mpeg4Decoder {
    /// `container_size` may be zeros when it is not known.
    pub fn new(config: &[u8], container_size: (u32, u32), limits: Limits) -> Result<Self> {
        let mut decoder = Self {
            limits,
            object_version: 1,
            color: ColorInfo::default(),
            layer: None,
            container_size,
            foreign: None,
            clock: Clock::default(),
            references: [None, None],
            order: Order::default(),
            end: None,
            only_checks: false,
            unknown: None,
            #[cfg(feature = "h263")]
            short: None,
        };
        decoder.configure(config)?;
        Ok(decoder)
    }

    /// Where the picture sent last ends, for data that does not tell. `None` when it is damaged.
    #[cfg(all(feature = "repair", feature = "mp4", feature = "h263"))]
    pub fn end_of_picture(&self) -> Option<u64> {
        self.short.as_ref().map_or(self.end, H263Decoder::end_of_picture)
    }

    fn configure(&mut self, config: &[u8]) -> Result<()> {
        for (offset, code, body) in sections(config) {
            if code != PICTURE {
                self.section(code, body, offset as u64)?;
            }
        }
        Ok(())
    }

    fn section(&mut self, code: u8, body: &[u8], offset: u64) -> Result<()> {
        let mut bits = BitReader::new(body);
        match code {
            FIRST_LAYER..=LAST_LAYER => {
                let mut layer =
                    Layer::parse(&mut bits, self.object_version).map_err(|refusal| convert(refusal, offset))?;
                self.limits.check_frame_size(layer.width, layer.height)?;
                if let Some((declared, written)) = &self.foreign
                    && *declared == layer
                {
                    layer = written.clone();
                }
                if self
                    .layer
                    .as_ref()
                    .is_some_and(|old| (old.width, old.height) != (layer.width, layer.height))
                {
                    self.order.flush();
                    self.references = [None, None];
                }
                self.layer = Some(layer);
            }
            VISUAL_OBJECT => self.visual_object(&mut bits),
            GROUP => self.clock.read_group(&mut bits),
            PICTURE => return self.picture(bits, offset),
            0..=0x1F | SEQUENCE | SEQUENCE_END | USER_DATA => {}
            _ => {
                return Err(Error::Malformed {
                    what: "MPEG-4 start code",
                    offset,
                });
            }
        }
        Ok(())
    }

    fn visual_object(&mut self, bits: &mut BitReader<'_>) {
        const VIDEO: u32 = 1;
        if bits.flag() {
            self.object_version = bits.read(4);
            bits.skip(3);
        }
        if bits.read(4) == VIDEO && bits.flag() {
            bits.skip(3);
            let full_range = bits.flag();
            let codes = if bits.flag() {
                std::array::from_fn(|_| bits.read(8) as u8)
            } else {
                [UNKNOWN_COLOR; 3]
            };
            self.color = ColorInfo::from_h273(full_range, codes);
        }
    }

    /// Whether the first picture is whole when it is read as one of this layer.
    fn is_layer_of(layer: &Layer, mut bits: BitReader<'_>) -> bool {
        Vop::parse(&mut bits, layer).is_ok_and(|vop| {
            let (references, distances) = (References::default(), Distances::default());
            vop.is_coded
                && vop.kind == VopKind::Intra
                && decode(&TABLES, layer, &vop, references, distances, &mut bits, false, false)
                    .1
                    .is_ok()
        })
    }

    /// Some files were cut and joined without care, and the header of the layer has another resolution of time than the
    /// pictures were written with. Old files of Microsoft may declare another size there than the container, which is
    /// right then. Returns the layer that the first picture can be decoded with.
    fn find_layer(&self, bits: &BitReader<'_>) -> Option<Layer> {
        let declared = self.layer.as_ref().filter(|_| self.references[1].is_none())?;
        if Vop::parse(&mut bits.clone(), declared).is_err() {
            let mut layers = (1..=MAX_TIME_BITS).map(|time_bits| Layer {
                time_bits,
                ..declared.clone()
            });
            return layers.find(|layer| Self::is_layer_of(layer, bits.clone()));
        }
        let (width, height) = self.container_size;
        let is_other = (width, height) != (declared.width, declared.height);
        if !is_other || width == 0 || height == 0 || self.limits.check_frame_size(width, height).is_err() {
            return None;
        }
        let layer = Layer {
            width,
            height,
            ..declared.clone()
        };
        (!Self::is_layer_of(declared, bits.clone()) && Self::is_layer_of(&layer, bits.clone())).then_some(layer)
    }

    fn picture(&mut self, mut bits: BitReader<'_>, offset: u64) -> Result<()> {
        if let Some(written) = self.find_layer(&bits)
            && let Some(declared) = self.layer.replace(written.clone())
        {
            self.foreign = Some((declared, written));
        }
        let Some(layer) = &self.layer else {
            return Err(Error::Malformed {
                what: "MPEG-4 picture without the header of its layer",
                offset,
            });
        };
        let vop = Vop::parse(&mut bits, layer).map_err(|refusal| convert(refusal, offset))?;
        // stands for a picture that was packed with an earlier one, or that was left out
        if !vop.is_coded {
            self.end = Some(end_of_section(offset, bits.position()));
            self.order.drop_surplus_time();
            return Ok(());
        }
        let is_reference = vop.kind != VopKind::Bidirectional;
        if !is_reference && self.references.iter().any(Option::is_none) {
            // belongs to pictures before the start of the stream
            self.order.drop_earliest_time();
            return Ok(());
        }
        let resolution = i64::from(layer.time_resolution);
        let mut distances = Distances::default();
        if is_reference {
            self.clock.add_reference(&vop, resolution);
        } else {
            distances = self.clock.distances(&vop, resolution);
        }
        if let Some(shade) = self.unknown.filter(|_| self.references[1].is_none()) {
            self.references[1] = Some(Picture::shaded(layer, shade));
        }
        let [older, newer] = self.references.each_ref().map(Option::as_ref);
        let references = match vop.kind {
            VopKind::Intra | VopKind::Predicted | VopKind::Sprite => References {
                past: newer,
                future: None,
            },
            VopKind::Bidirectional => References {
                past: older,
                future: newer,
            },
        };
        let (picture, result) = decode(
            &TABLES,
            layer,
            &vop,
            references,
            distances,
            &mut bits,
            !self.only_checks,
            self.unknown.is_some(),
        );
        self.end = end_of_picture(result, &bits).map(|bits| end_of_section(offset, bits));
        let size = (layer.width, layer.height);
        let mut frame = to_frame(&picture.planes, size, Chroma::Yuv420, self.color);
        frame.pixel_aspect = layer.pixel_aspect;
        frame.damaged = result.is_err();
        if is_reference {
            self.order.add_reference(frame);
            self.references.swap(0, 1);
            self.references[1] = Some(picture);
        } else {
            self.order.show(frame);
        }
        result.map_err(|what| Error::Malformed { what, offset })
    }
}

impl VideoDecoder for Mpeg4Decoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if let Some(config) = &packet.new_config {
            self.configure(config)?;
        }
        if packet.data.len() <= REPEAT_MARK_BYTES {
            return Ok(());
        }
        if BitReader::new(&packet.data).peek(SHORT_HEADER_BITS) == SHORT_HEADER {
            #[cfg(feature = "h263")]
            return self
                .short
                .get_or_insert_with(|| {
                    let mut short = H263Decoder::new(Dialect::Itu, self.limits);
                    if self.only_checks {
                        short.only_check();
                    }
                    if let Some(shade) = self.unknown {
                        short.shade_unknown(shade);
                    }
                    short
                })
                .send(packet);
            #[cfg(not(feature = "h263"))]
            return Err(Error::Unsupported("H.263 pictures".to_owned()));
        }
        self.end = None;
        self.order.add_time(packet.pts);
        let mut first_error = None;
        let mut has_sections = false;
        for (at, code, body) in sections(&packet.data) {
            has_sections = true;
            if let Err(error) = self.section(code, body, packet.offset + at as u64) {
                first_error.get_or_insert(error);
            }
        }
        if !has_sections {
            return Err(Error::Malformed {
                what: "MPEG-4 packet without a start code",
                offset: packet.offset,
            });
        }
        if first_error.is_none() && has_sections && has_foreign_start(&packet.data) {
            first_error = Some(Error::Malformed {
                what: "MPEG-4 packet that does not begin with a start code",
                offset: packet.offset,
            });
        }
        first_error.map_or(Ok(()), Err)
    }

    fn receive(&mut self) -> Option<Frame> {
        #[cfg(feature = "h263")]
        if let Some(frame) = self.short.as_mut().and_then(VideoDecoder::receive) {
            return Some(frame);
        }
        self.order.next_frame()
    }

    fn only_check(&mut self) {
        self.only_checks = true;
    }

    fn shade_unknown(&mut self, shade: Shade) {
        self.unknown = Some(shade);
        self.order.keep_own_times();
    }

    fn flush(&mut self) -> Result<()> {
        self.order.flush();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_pictures_are_not_empty() {
        let picture = |body: &[u8]| [&[0, 0, 1, PICTURE][..], body].concat();
        // with times of 5 bits, in the last one behind six seconds
        for empty in [
            &[0x51, 0xCF][..],
            &[0x53, 0x4F],
            &[0x53, 0x4F, 0, 0],
            &[0b0111_1111, 0b0100_0111, 0b0011_1111],
            &[],
        ] {
            assert!(is_placeholder(&picture(empty)), "{empty:x?}");
        }
        // pictures of 16x16 without any change, as ffmpeg writes them
        for coded in [
            [0x50, 0xF0, 0x23, 0x7F],
            [0x51, 0x60, 0x23, 0x7F],
            [0x52, 0xF0, 0x23, 0x7F],
            [0x51, 0xF1, 0xF3, 0x7F],
        ] {
            assert!(!is_placeholder(&picture(&coded)), "{coded:x?}");
        }
        let packed = [picture(&[0x51, 0xCF]), picture(&[0x52, 0xF0, 0x23, 0x7F])].concat();
        assert_eq!(kinds(&packed).count(), 1);
    }
}
