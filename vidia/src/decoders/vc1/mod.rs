//! VC-1 (SMPTE ST 421), the codec of Windows Media Video 9, written from the standard: all three profiles.

#![expect(
    clippy::indexing_slicing,
    reason = "all indices follow from the picture size and from tables; a mistake is caught by `Guarded`"
)]

mod bidirectional;
mod bitplane;
mod blocks;
mod coefficients;
mod compensation;
mod context;
mod deblock;
mod frame;
mod header;
mod interlaced;
mod macroblock;
mod motion;
mod picture;
mod prediction;
mod range;
mod reference;
mod scanner;
mod smooth;
pub mod tables;
mod transform;
mod workspace;

use std::{borrow::Cow, sync::LazyLock};

use context::{Context, Target};
use frame::{Coding, FrameHeader, Kind};
use header::{Parsed, Profile, Refusal, Sequence, Tools, malformed, unsupported};
use macroblock::References;
use picture::{Picture, PictureReader};
use reference::Reference;
pub use scanner::Scanner;
use tables::Tables;
use workspace::Workspace;

use crate::decoders::common::{
    VideoDecoder,
    blocks::{bits::BitReader, order::Order, picture::Plane, sections},
    error::{Error, Result},
    limits::Limits,
    media::{Frame, Packet, VideoCodec, VideoTrack},
};

static TABLES: LazyLock<Tables> = LazyLock::new(Tables::new);

/// Packets of the simple and main profile up to this size stand for a repeated picture.
const LONGEST_REPETITION: usize = 1;

const SLICE: u8 = 0x0B;
const FIELD: u8 = 0x0C;
const FRAME: u8 = 0x0D;
const ENTRY_POINT: u8 = 0x0E;
const SEQUENCE: u8 = 0x0F;

/// Size of the picture if this is a sequence header, the start code left out.
pub fn picture_size(unit: &[u8]) -> Option<(u32, u32)> {
    let (&SEQUENCE, body) = unit.split_first()? else {
        return None;
    };
    let sequence = Sequence::parse(&mut BitReader::new(&unescape(body)));
    Some(sequence.map_or((0, 0), |sequence| (sequence.width, sequence.height)))
}

/// Entry points stand in front of pictures that need none before them.
pub fn starts_with_key_frame(data: &[u8]) -> bool {
    sections(data)
        .take_while(|&(_, code, _)| code != FRAME)
        .any(|(_, code, _)| code == ENTRY_POINT)
}

/// Everything before the first picture if a sequence header is there.
pub fn headers(data: &[u8]) -> Option<&[u8]> {
    let has_sequence = sections(data).any(|(_, code, _)| code == SEQUENCE);
    let end = sections(data)
        .find(|&(_, code, _)| code == FRAME)
        .map_or(data.len(), |(at, ..)| at);
    data.get(..end).filter(|_| has_sequence)
}

/// Without the bytes that keep start codes out of the data.
fn unescape(data: &[u8]) -> Cow<'_, [u8]> {
    const LARGEST_ESCAPED: u8 = 3;
    let mut found = memchr::memmem::find_iter(data, &[0, 0, LARGEST_ESCAPED]).peekable();
    if found.peek().is_none() {
        return Cow::Borrowed(data);
    }
    let mut kept = Vec::with_capacity(data.len());
    let mut from = 0;
    for at in found {
        let escape = at + 2;
        if data.get(escape + 1).is_none_or(|&next| next <= LARGEST_ESCAPED) {
            kept.extend_from_slice(&data[from..escape]);
            from = escape + 1;
        }
    }
    kept.extend_from_slice(&data[from..]);
    Cow::Owned(kept)
}

fn read_settings(sequence: &mut Option<Sequence>, code: u8, body: &[u8]) -> Parsed<()> {
    let body = unescape(body);
    let mut bits = BitReader::new(&body);
    match (code, sequence) {
        (SEQUENCE, sequence) => {
            let mut new = Sequence::parse(&mut bits)?;
            // the next entry point follows, but a picture that comes before it is better decoded than lost
            new.tools = sequence.take().and_then(|old| old.tools);
            *sequence = Some(new);
            Ok(())
        }
        (ENTRY_POINT, Some(sequence)) => sequence.read_entry_point(&mut bits),
        _ => Ok(()),
    }
}

/// Data of a picture or field from its header on, or of one of its slices.
struct Part<'d> {
    data: Cow<'d, [u8]>,
    is_slice: bool,
}

/// A decoded picture on its way into a frame.
struct Decoded {
    planes: [Plane; 3],
    error: Option<Refusal>,
}

pub struct Vc1Decoder {
    limits: Limits,
    sequence: Option<Sequence>,
    /// Past and future reference.
    references: [Option<Reference>; 2],
    work: Workspace,
    /// Changes with every predicted picture of the simple and main profile.
    rounds_down: bool,
    order: Order,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
}

fn convert(refusal: Refusal, offset: u64) -> Error {
    match refusal {
        Refusal::Malformed(what) => Error::Malformed { what, offset },
        Refusal::Unsupported(what) => Error::Unsupported(what.to_owned()),
    }
}

impl Vc1Decoder {
    pub fn new(video: &VideoTrack, config: &[u8], limits: Limits) -> Result<Self> {
        let mut decoder = Self {
            limits,
            sequence: None,
            references: [None, None],
            work: Workspace::default(),
            rounds_down: false,
            order: Order::default(),
            only_checks: false,
        };
        if video.codec == VideoCodec::Wmv3 {
            let sequence = Sequence::parse_short(config, (video.width, video.height));
            decoder.sequence = Some(sequence.map_err(|refusal| convert(refusal, 0))?);
        } else {
            decoder.configure(config).map_err(|refusal| convert(refusal, 0))?;
        }
        Ok(decoder)
    }

    /// Reads the headers in front of pictures.
    fn configure(&mut self, data: &[u8]) -> Parsed<()> {
        for (_, code, body) in sections(data) {
            read_settings(&mut self.sequence, code, body)?;
        }
        Ok(())
    }

    fn decode_packet(&mut self, data: &[u8]) -> Parsed<()> {
        if self
            .sequence
            .as_ref()
            .is_some_and(|sequence| sequence.profile != Profile::Advanced)
        {
            return self.decode_frame(&[Part {
                data: Cow::Borrowed(data),
                is_slice: false,
            }]);
        }
        let mut parts = Vec::new();
        let first = sections(data).next().map_or(data.len(), |(at, ..)| at);
        let has_bare_frame = data[..first].iter().any(|&byte| byte != 0);
        if has_bare_frame {
            // the start code may be left out where the container tells where frames begin
            parts.push(Part {
                data: unescape(&data[..first]),
                is_slice: false,
            });
        }
        let mut result = Ok(());
        for (_, code, body) in sections(data) {
            match code {
                FRAME => {
                    if !parts.is_empty() {
                        result = result.and(self.decode_frame(&parts));
                        parts.clear();
                    }
                    parts.push(Part {
                        data: unescape(body),
                        is_slice: false,
                    });
                }
                FIELD | SLICE if parts.is_empty() => return malformed("VC-1 slice without its picture"),
                FIELD | SLICE => parts.push(Part {
                    data: unescape(body),
                    is_slice: code == SLICE,
                }),
                _ => result = result.and(read_settings(&mut self.sequence, code, body)),
            }
        }
        if parts.is_empty() {
            result
        } else {
            result.and(self.decode_frame(&parts))
        }
    }

    fn decode_frame(&mut self, parts: &[Part<'_>]) -> Parsed<()> {
        let Some(sequence) = self.sequence.clone() else {
            return malformed("VC-1 picture without a sequence header");
        };
        let Some(tools) = sequence.tools.clone() else {
            return malformed("VC-1 picture without an entry point");
        };
        if self.limits.check_frame_size(sequence.width, sequence.height).is_err() {
            return unsupported("VC-1 picture of this size");
        }
        let [first, ..] = parts else {
            return Ok(());
        };
        let is_advanced = sequence.profile == Profile::Advanced;
        let mut bits = BitReader::new(&first.data);
        if first.data.len() <= LONGEST_REPETITION && !is_advanced {
            return self.repeat(&sequence, &tools);
        }
        let mut header = if is_advanced {
            FrameHeader::parse_advanced(&mut bits, &sequence, &tools)?
        } else {
            FrameHeader::parse_short(&mut bits, &sequence, &tools)?
        };
        let Some(kinds) = header.kinds else {
            return self.repeat(&sequence, &tools);
        };
        let size = reference::macroblocks(&sequence, header.coding == Coding::Progressive);
        if self
            .references
            .iter()
            .flatten()
            .any(|reference| reference.size != size && !reference.is_same_size(size))
        {
            self.references = [None, None];
        }
        let needed = kinds.iter().map(|kind| match kind {
            Kind::Predicted => 1,
            Kind::Bidirectional => 2,
            _ => 0,
        });
        let present = self.references.iter().flatten().count();
        // the second field may refer to the first one
        let needed = if header.coding == Coding::Fields && kinds == [Kind::Intra, Kind::Predicted] {
            0
        } else {
            needed.max().unwrap_or(0)
        };
        if needed > present {
            // bidirectional ones at the start belong to a part that is not there
            return if needed == 2 {
                self.order.drop_earliest_time();
                Ok(())
            } else {
                malformed("VC-1 picture without its reference")
            };
        }
        let context = Context {
            sequence: &sequence,
            tools: &tools,
            parts,
        };
        if header.coding == Coding::Fields {
            return self.decode_fields(&context, bits, &mut header, kinds);
        }
        let picture = PictureReader {
            bits: &mut bits,
            tables: &TABLES,
            sequence: &sequence,
            tools: &tools,
            size,
        }
        .read(&mut header, kinds[0])?;
        self.prepare_references(&header, &picture);
        let decoded = self.decode_picture(&context, bits, &header, &picture, size);
        self.finish(&context, &header, decoded, kinds[0].is_reference(), None)
    }

    /// Changes the reference as the header of a predicted picture tells.
    fn prepare_references(&mut self, header: &FrameHeader, picture: &Picture) {
        if picture.kind.is_intra() {
            self.rounds_down = true;
        } else if picture.kind == Kind::Predicted {
            self.rounds_down = !self.rounds_down;
            if let Some(reference) = &mut self.references[1] {
                reference.set_reduced(header.range_reduced);
                reference.change_intensity(picture.intensities);
            }
        }
        if let Some(rounds_down) = header.rounds_down {
            self.rounds_down = rounds_down;
        }
    }

    /// Decodes a frame.
    fn decode_picture(
        &mut self,
        context: &Context<'_>,
        bits: BitReader<'_>,
        header: &FrameHeader,
        picture: &Picture,
        size: (usize, usize),
    ) -> Decoded {
        let mut planes = reference::new_planes(size, !self.only_checks);
        let is_future = picture.kind == Kind::Predicted;
        let [past, future] = &self.references;
        let views = if is_future { [future, &None] } else { [past, future] };
        let references = References {
            views: views.map(|reference| reference.as_ref().map(|reference| reference.view(context.sequence))),
            future: future.as_ref(),
            fields: None,
        };
        let target = Target {
            work: &mut self.work,
            planes: &mut planes,
            size,
            rounds_down: self.rounds_down,
        };
        let error = context
            .decode(bits, header, picture, references, target, 0..context.parts.len())
            .err();
        if error.is_some()
            && let Some(reference) = views.into_iter().flatten().next_back()
        {
            reference.conceal(&mut planes, &self.work, size, (0, 1));
        }
        Decoded { planes, error }
    }

    /// Shows the last reference again.
    fn repeat(&mut self, sequence: &Sequence, tools: &Tools) -> Parsed<()> {
        let Some(newest) = &self.references[1] else {
            return malformed("VC-1 picture without its reference");
        };
        let copy = newest.repeated();
        self.order.add_reference(copy.to_frame(sequence, tools));
        self.references.swap(0, 1);
        self.references[1] = Some(copy);
        Ok(())
    }

    fn finish(
        &mut self,
        context: &Context<'_>,
        header: &FrameHeader,
        decoded: Decoded,
        is_reference: bool,
        fields: Option<[Vec<motion::Motion>; 2]>,
    ) -> Parsed<()> {
        let motion = fields.unwrap_or_else(|| [self.work.motion[0].blocks.clone(), Vec::new()]);
        let reference = Reference::new(decoded.planes, header, motion, self.work.size);
        let mut frame: Frame = reference.to_frame(context.sequence, context.tools);
        frame.damaged = decoded.error.is_some();
        if is_reference {
            self.order.add_reference(frame);
            self.references.swap(0, 1);
            self.references[1] = Some(reference);
        } else {
            self.order.show(frame);
        }
        decoded.error.map_or(Ok(()), Err)
    }
}

impl VideoDecoder for Vc1Decoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if let Some(config) = &packet.new_config {
            self.configure(config)
                .map_err(|refusal| convert(refusal, packet.offset))?;
        }
        if packet.data.is_empty() {
            return Ok(());
        }
        self.order.add_time(packet.pts);
        self.decode_packet(&packet.data)
            .map_err(|refusal| convert(refusal, packet.offset))
    }

    fn receive(&mut self) -> Option<Frame> {
        self.order.next_frame()
    }

    fn only_check(&mut self) {
        self.only_checks = true;
    }

    fn flush(&mut self) -> Result<()> {
        self.order.flush();
        Ok(())
    }
}
