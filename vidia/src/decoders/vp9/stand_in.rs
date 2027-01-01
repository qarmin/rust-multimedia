//! Frames that take the place of damaged ones: of every tile the part that can be read as it is, and behind it what the picture before
//! shows.
//!
//! A tile tells only at its end that it was read wrongly, and shows noise from the fault on.

use std::sync::Arc;

use imagia::desync::intact_parts;

use super::{
    State, Vp9Decoder,
    adaptation::Counts,
    block::BlockSize,
    decoded::Decoded,
    header::{FrameHeader, Header},
    parser::{AboveContexts, FrameContext, LeftContexts, Parser, Place},
    residual::{BlockProbabilities, Coefficients, Extent, Target},
    superframe,
    tile::{self, Buffers, TileDecoder},
    tile_bits::TileBits,
    tiles::{open_bits, split_tiles, tile_range},
};
use crate::decoders::common::{
    StandIn,
    bool_decoder::{Decisions, EVEN},
    bool_encoder::BoolEncoder,
    desync::Copier,
    interrupt,
    links::Need,
    media::Packet,
};

/// Evidence with which a tile counts as damaged that may only be followed by other data.
const LEAST_DOUBT: f32 = 8.0;

/// Reads a tile and writes it again, without what is lost.
struct TileCopier<'a> {
    copier: Copier<'a>,
    /// The first block that is lost.
    lost_from: Option<usize>,
    blocks: usize,
    /// That the blocks belong to a picture, up to the first one that cannot be right.
    evidence: Vec<f32>,
    filled: Vec<(Place, BlockSize)>,
}

impl<'a> TileCopier<'a> {
    fn new(data: &'a [u8], lost_from: Option<usize>) -> Self {
        let mut copier = Copier::new(data, 0, 1.0);
        copier.replace(EVEN, false);
        Self {
            copier,
            lost_from,
            blocks: 0,
            evidence: Vec::new(),
            filled: Vec::new(),
        }
    }

    fn is_lost(&self) -> bool {
        self.lost_from.is_some_and(|from| self.blocks >= from)
    }

    /// The first block that is not part of the picture.
    fn fault(&self) -> usize {
        let (from, doubt) = intact_parts(self.evidence.iter().copied());
        let bits = self.copier.bits();
        let has_surplus = self.evidence.len() == self.blocks && bits.consumed_bytes() < bits.data().len() / 2;
        if has_surplus && doubt < LEAST_DOUBT {
            self.blocks
        } else {
            from
        }
    }
}

impl Decisions for TileCopier<'_> {
    fn bool(&mut self, probability: u8) -> bool {
        self.bool_or(probability, false)
    }
}

impl TileBits for TileCopier<'_> {
    fn bool_or(&mut self, probability: u8, plain: bool) -> bool {
        if self.is_lost() {
            self.copier.written().put(plain, probability);
            plain
        } else {
            self.copier.bool(probability)
        }
    }

    fn coefficients(
        &mut self,
        coefficients: &mut Coefficients,
        probabilities: &BlockProbabilities,
        counts: &mut Counts,
        target: &Target,
        context: usize,
    ) -> Extent {
        coefficients.read_portable(self, probabilities, counts, target, context)
    }

    fn end_block(&mut self, place: Place, size: BlockSize, is_faulty: bool) {
        if self.is_lost() {
            self.filled.push((place, size));
        }
        let evidence = self.copier.take_evidence();
        if self.evidence.len() == self.blocks && !is_faulty && self.copier.is_within_data() {
            self.evidence.push(evidence);
        }
        self.blocks += 1;
    }
}

/// Writes a header that changes no probability.
struct Unchanged(BoolEncoder);

impl Decisions for Unchanged {
    fn bool(&mut self, probability: u8) -> bool {
        self.0.put(false, probability);
        false
    }
}

/// What a tile leaves behind for those below it, besides its own data.
#[derive(Clone)]
struct Around {
    decoded: Decoded<u8>,
    above: AboveContexts,
}

struct Patched {
    data: Vec<u8>,
    filled: Vec<bool>,
    /// The kept probabilities that were not changed as they should. Those that adapt may still be right after a frame with little damage.
    lost_contexts: Vec<usize>,
}

impl State {
    /// Whether what the frames go on with was not lost together with an earlier one.
    pub(super) fn has_references(&self, packet: &[u8]) -> bool {
        let mut state = self.clone();
        for frame in superframe::split(packet).0 {
            let sizes = state.stored_sizes();
            match state.persistent.read_header(frame, &sizes) {
                Ok((Header::Frame(header), _)) if header.is_independent() => return true,
                Ok((Header::Frame(header), _)) if state.lost_contexts[header.used_context()] => return false,
                _ => {}
            }
        }
        self.stored.iter().any(Option::is_some)
    }

    /// A frame that shows the last picture again and changes nothing.
    fn repetition(&self) -> Option<Patched> {
        let shown = self.shown.as_ref()?;
        let slot = self
            .stored
            .iter()
            .position(|stored| stored.as_ref().is_some_and(|stored| Arc::ptr_eq(stored, shown)))?;
        Some(Patched {
            data: self.persistent.show(slot),
            filled: Vec::new(),
            lost_contexts: (0..self.contexts.len()).collect(),
        })
    }
}

impl Vp9Decoder {
    /// The packet with other frames in place of those with a fault, which are decoded on the way.
    pub(super) fn replaced(&mut self, packet: &Packet<'_>) -> Option<StandIn> {
        let (parts, fault) = superframe::split(&packet.data);
        let mut has_fault = fault.is_some();
        let mut frames = Vec::with_capacity(parts.len());
        for part in parts {
            let before = self.state.clone();
            if matches!(self.decode_frame(part, packet, Need::Everything), Ok(None)) {
                frames.push(part.to_vec());
                continue;
            }
            self.state = before.clone();
            let patched = self.patched(part);
            self.state = before;
            let Patched {
                data,
                filled,
                lost_contexts,
            } = patched?;
            self.filled = filled;
            let result = self.decode_frame(&data, packet, Need::Everything);
            self.filled = Vec::new();
            for context in lost_contexts {
                self.state.lost_contexts[context] = true;
            }
            if !matches!(result, Ok(None)) {
                return None;
            }
            has_fault = true;
            frames.push(data);
        }
        has_fault.then_some(StandIn {
            data: superframe::join(&frames)?,
            empty: Vec::new(),
            has_fault,
            unknown: 0.0,
        })
    }

    /// The other frame. Leaves the decoder in a state that is of no use.
    fn patched(&mut self, data: &[u8]) -> Option<Patched> {
        let repetition = self.state.repetition();
        let sizes = self.state.stored_sizes();
        let Ok((Header::Frame(header), used)) = self.state.persistent.read_header(data, &sizes) else {
            return repetition;
        };
        self.limits
            .check_frame_size(header.size.width as u32, header.size.height as u32)
            .ok()?;
        self.reset(&header);
        let (start, rest) = data.split_at_checked(used)?;
        let (compressed, tiles) = rest.split_at_checked(header.compressed_size).unwrap_or((rest, &[]));
        let context = header.used_context();
        let mut probabilities = self.state.contexts[context].clone();
        let modes = open_bits(compressed).and_then(|mut bits| {
            let modes = probabilities.read_updates(&mut bits, &header);
            bits.is_at_end().then_some(modes)
        });
        let has_compressed = modes.is_some();
        let (compressed, modes) = if let Some(modes) = modes {
            (compressed.to_vec(), modes)
        } else {
            probabilities.clone_from(&self.state.contexts[context]);
            let mut unchanged = Unchanged(BoolEncoder::new());
            unchanged.flag();
            let modes = probabilities.read_updates(&mut unchanged, &header);
            (unchanged.0.finish(), modes)
        };
        let previous = std::mem::take(&mut self.state.previous);
        let uses_previous = previous.size == header.size && previous.is_shown && !header.is_resilient;
        let frame = FrameContext {
            header: &header,
            segmentation: &self.state.persistent.segmentation,
            probabilities: &probabilities,
            modes,
            columns: header.size.columns(),
            rows: header.size.rows(),
            previous_blocks: uses_previous.then_some(&previous.blocks[..]),
            previous_segments: &self.state.segments,
            lacks_references: [false; 3],
            knowledge: None,
        };
        let is_readable = has_compressed && !self.state.lost_contexts[context];
        let mut data = header.with_compressed_size(start, compressed.len())?;
        data.extend(compressed);
        let (tiles, filled) = self.patched_tiles(tiles, &frame, is_readable)?;
        data.extend(tiles);
        let kept = filled.iter().filter(|is_filled| !**is_filled).count();
        let is_adapted_wrongly = header.adapts_context && kept < filled.len() / 2;
        let is_lost = !has_compressed || is_adapted_wrongly;
        let lost_contexts = (header.saves_context && is_lost).then_some(context);
        Some(Patched {
            data,
            filled,
            lost_contexts: lost_contexts.into_iter().collect(),
        })
    }

    /// The data of all tiles and the 8x8 units that are filled.
    fn patched_tiles(&self, data: &[u8], frame: &FrameContext<'_>, is_readable: bool) -> Option<(Vec<u8>, Vec<bool>)> {
        let header = frame.header;
        let columns = 1 << header.tile_columns_log2;
        let count = columns << header.tile_rows_log2;
        let (tiles, _) = split_tiles(data, count);
        let format = self.state.persistent.format;
        let mut around = Around {
            decoded: Decoded::new(header.size, &format, self.state.segments.clone(), false),
            above: AboveContexts::new(frame.columns),
        };
        let quantizers = tile::quantizers(&header.quantization, frame.segmentation, format.bit_depth);
        let mut buffers = Buffers::default();
        let mut walk = |around: &mut Around, index: usize, bits| {
            let mut decoder = TileDecoder {
                parser: Parser {
                    frame,
                    bits,
                    counts: &mut around.decoded.counts,
                    blocks: &mut around.decoded.blocks,
                    segments: &mut around.decoded.segments,
                    above: &mut around.above,
                    left: LeftContexts::default(),
                    columns: tile_range(index % columns, header.tile_columns_log2, frame.columns),
                    fault: None,
                },
                format,
                planes: &mut around.decoded.planes,
                sources: &[None, None, None],
                quantizers: &quantizers,
                has_samples: false,
                buffers: &mut buffers,
                known: &mut [],
            };
            let fault = decoder.run(tile_range(index / columns, header.tile_rows_log2, frame.rows));
            (!interrupt::requested()).then_some((decoder.parser.bits, fault))
        };
        let mut written = Vec::new();
        let mut filled = vec![false; frame.columns * frame.rows];
        for index in 0..count {
            let data = tiles.get(index).map_or(&[][..], |&(_, data)| data);
            let mut lost_from = 0;
            let mut whole = None;
            if is_readable && open_bits(data).is_some() {
                let before = around.clone();
                let (bits, fault) = walk(&mut around, index, TileCopier::new(data, None))?;
                if fault.is_none() && bits.copier.bits().is_at_end() {
                    whole = Some(data.to_vec());
                } else {
                    lost_from = bits.fault();
                    around = before;
                }
            }
            let tile = if let Some(whole) = whole {
                whole
            } else {
                let (bits, _) = walk(&mut around, index, TileCopier::new(data, Some(lost_from)))?;
                for &(place, size) in &bits.filled {
                    for row in filled.chunks_mut(frame.columns).skip(place.row).take(size.rows()) {
                        let end = frame.columns.min(place.column + size.columns());
                        row[place.column..end].fill(true);
                    }
                }
                bits.copier.finish()
            };
            if index + 1 < count {
                written.extend(u32::try_from(tile.len()).ok()?.to_be_bytes());
            }
            written.extend(tile);
        }
        Some((written, filled))
    }
}

impl FrameHeader {
    /// The bytes of the uncompressed header for a compressed one of another size.
    fn with_compressed_size(&self, header: &[u8], size: usize) -> Option<Vec<u8>> {
        let size = u32::from(u16::try_from(size).ok()?);
        let [byte, bit] = self.compressed_size_place;
        let mut header = header.to_vec();
        // the size ends the header, and where it starts with a byte it has only two
        header.push(0);
        let shift = u8::BITS - bit as u32;
        let place = header.get_mut(byte..byte + 3)?;
        let old = u32::from_be_bytes([0, place[0], place[1], place[2]]);
        let mask = u32::from(u16::MAX) << shift;
        place.copy_from_slice(&(old & !mask | size << shift).to_be_bytes()[1..]);
        header.pop();
        Some(header)
    }
}

#[cfg(all(test, feature = "containers"))]
mod tests {
    use crate::{
        Limits,
        decoders::{common::damaging::assert_stand_ins_have_no_faults, vp9::Vp9Decoder},
    };

    #[test]
    fn stand_ins_have_no_faults() {
        let names = [
            "vp9/profile0.webm",
            "vp9/alt_ref.webm",
            "vp9/odd_size.mp4",
            "vp9/profile2_10bit.webm",
            "vp9/profile3_12bit_422.webm",
            "vp9/resilient.webm",
            "vp9/tiles.webm",
        ];
        assert_stand_ins_have_no_faults(&names, || Vp9Decoder::new(Limits::default()));
    }
}
