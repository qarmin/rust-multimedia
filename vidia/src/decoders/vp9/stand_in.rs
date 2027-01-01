//! Frames that take the place of damaged ones: of every tile the part that can be read as it is, and behind it what the picture before
//! shows.
//!
//! A tile tells only at its end that it was read wrongly, and shows noise from the fault on.

use std::{borrow::Cow, ops::Range, sync::Arc};

use imagia::desync::intact_parts;

use super::{
    State, Vp9Decoder,
    adaptation::Counts,
    block::BlockSize,
    corrected::{corrected_tile, corrected_updates, tally},
    decoded::Decoded,
    header::{Format, FrameHeader, Header},
    parser::{AboveContexts, FrameContext, LeftContexts, Parser, Place},
    probabilities::Probabilities,
    residual::{BlockProbabilities, Coefficients, Extent, Target},
    superframe,
    tile::{self, Buffers, Quantizers, TileDecoder},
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
    searches::Searches,
};

/// Evidence with which a tile counts as damaged that may only be followed by other data.
const LEAST_DOUBT: f32 = 8.0;

/// What is known of probabilities behind a damaged frame that changed them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Trust {
    #[default]
    Exact,
    /// Frames may still be read for a while with them, but a fault of these themselves cannot be told from that.
    Doubtful,
    Lost,
}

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

/// What the tiles of a frame have in common when they are only read.
struct TileReader<'a> {
    frame: &'a FrameContext<'a>,
    format: Format,
    quantizers: Quantizers,
}

impl TileReader<'_> {
    fn rows(&self, index: usize) -> Range<usize> {
        let header = self.frame.header;
        tile_range(
            index >> header.tile_columns_log2,
            header.tile_rows_log2,
            self.frame.rows,
        )
    }

    fn decoder<'a, B>(
        &'a self,
        index: usize,
        around: &'a mut Around,
        buffers: &'a mut Buffers<u8>,
        bits: B,
    ) -> TileDecoder<'a, u8, B> {
        let columns_log2 = self.frame.header.tile_columns_log2;
        TileDecoder {
            parser: Parser {
                frame: self.frame,
                bits,
                counts: &mut around.decoded.counts,
                blocks: &mut around.decoded.blocks,
                segments: &mut around.decoded.segments,
                above: &mut around.above,
                left: LeftContexts::default(),
                columns: tile_range(index % (1 << columns_log2), columns_log2, self.frame.columns),
                fault: None,
            },
            format: self.format,
            planes: &mut around.decoded.planes,
            sources: &[None, None, None],
            quantizers: &self.quantizers,
            has_samples: false,
            buffers,
            known: &mut [],
        }
    }
}

/// The tiles of a frame.
struct Tiles {
    data: Vec<u8>,
    /// The 8x8 units without data of their own.
    filled: Vec<bool>,
    are_whole: bool,
}

struct Patched {
    data: Vec<u8>,
    filled: Vec<bool>,
    /// The kept probabilities that were not changed as they should.
    distrusted: Vec<(usize, Trust)>,
    /// That all of it is as the encoder wrote it.
    is_whole: bool,
}

impl State {
    /// Whether what the frames go on with was not lost together with an earlier one.
    pub(super) fn has_references(&self, packet: &[u8]) -> bool {
        let mut state = self.clone();
        for frame in superframe::split(packet).0 {
            let sizes = state.stored_sizes();
            match state.persistent.read_header(frame, &sizes) {
                Ok((Header::Frame(header), _)) if header.is_independent() => return true,
                Ok((Header::Frame(header), _)) if state.trust[header.used_context()] == Trust::Lost => return false,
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
            distrusted: (0..self.contexts.len()).map(|context| (context, Trust::Lost)).collect(),
            is_whole: false,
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
                distrusted,
                is_whole,
            } = patched?;
            self.filled = filled;
            let result = self.decode_frame(&data, packet, Need::Everything);
            self.filled = Vec::new();
            for (context, trust) in distrusted {
                self.state.trust[context] = trust;
            }
            self.state.previous.is_doubtful |= !is_whole;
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
        let read = |data: &[u8], probabilities: &mut Probabilities| {
            let mut bits = open_bits(data)?;
            let modes = probabilities.read_updates(&mut bits, &header);
            bits.is_at_end().then_some(modes)
        };
        let mut compressed = Cow::Borrowed(compressed);
        let mut modes = read(&compressed, &mut probabilities);
        if modes.is_none() {
            probabilities.clone_from(&self.state.contexts[context]);
            let corrected = self.searches.corrected(&compressed, |decisions| {
                corrected_updates(&header, &probabilities, &compressed, decisions)
            });
            if let Some(corrected) = corrected {
                modes = read(&corrected, &mut probabilities);
                compressed = Cow::Owned(corrected);
            }
        }
        let has_compressed = modes.is_some();
        let (compressed, modes) = if let Some(modes) = modes {
            (compressed.into_owned(), modes)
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
        let trust = if has_compressed {
            self.state.trust[context]
        } else {
            Trust::Lost
        };
        let mut data = header.with_compressed_size(start, compressed.len())?;
        data.extend(compressed);
        let format = self.state.persistent.format;
        let reader = TileReader {
            frame: &frame,
            format,
            quantizers: tile::quantizers(&header.quantization, frame.segmentation, format.bit_depth),
        };
        // the length of vectors also depends on those of the picture before
        let can_search = trust == Trust::Exact && !(uses_previous && previous.is_doubtful);
        let searches = can_search.then_some(&self.searches);
        let Tiles {
            data: tiles,
            filled,
            are_whole,
        } = reader.patched(tiles, self.state.segments.clone(), trust != Trust::Lost, searches)?;
        data.extend(tiles);
        let kept = filled.iter().filter(|is_filled| !**is_filled).count();
        // those that adapt are nearly right behind a frame with little damage
        let trust = if !has_compressed || header.adapts_context && kept < filled.len() / 2 {
            Trust::Lost
        } else if header.adapts_context && !are_whole {
            Trust::Doubtful
        } else {
            trust
        };
        let distrusted = header.saves_context.then_some((context, trust));
        Some(Patched {
            data,
            filled,
            distrusted: distrusted.into_iter().collect(),
            is_whole: has_compressed && are_whole,
        })
    }
}

impl TileReader<'_> {
    /// Goes through a tile. `None` when the work was cancelled.
    fn walk<'a>(
        &self,
        index: usize,
        around: &mut Around,
        buffers: &mut Buffers<u8>,
        bits: TileCopier<'a>,
    ) -> Option<(TileCopier<'a>, Option<&'static str>)> {
        let mut decoder = self.decoder(index, around, buffers, bits);
        let fault = decoder.run(self.rows(index));
        (!interrupt::requested()).then_some((decoder.parser.bits, fault))
    }

    /// Without `searches` no wrong bits are searched for.
    fn patched(&self, data: &[u8], segments: Vec<u8>, is_readable: bool, searches: Option<&Searches>) -> Option<Tiles> {
        let frame = self.frame;
        let header = frame.header;
        let count = 1 << (header.tile_columns_log2 + header.tile_rows_log2);
        let (tiles, _) = split_tiles(data, count);
        let mut around = Around {
            decoded: Decoded::new(header.size, &self.format, segments, false),
            above: AboveContexts::new(frame.columns),
        };
        let mut buffers = Buffers::default();
        let mut written = Vec::new();
        let mut filled = vec![false; frame.columns * frame.rows];
        let mut are_whole = true;
        for index in 0..count {
            let mut data = Cow::Borrowed(tiles.get(index).map_or(&[][..], |&(_, data)| data));
            let mut lost_from = 0;
            let mut is_whole = false;
            if is_readable && open_bits(&data).is_some() {
                let before = around.clone();
                let mut is_intact = |data: &[u8], around: &mut Around, buffers: &mut Buffers<u8>| {
                    let (bits, fault) = self.walk(index, around, buffers, TileCopier::new(data, None))?;
                    is_whole = fault.is_none() && bits.copier.bits().is_at_end();
                    lost_from = bits.fault();
                    Some(is_whole)
                };
                let needs_repair = !is_intact(&data, &mut around, &mut buffers)?;
                if needs_repair {
                    around.clone_from(&before);
                }
                if needs_repair && let Some(searches) = searches {
                    let corrected = searches.corrected(&data, |decisions| {
                        let decoder = self.decoder(index, &mut around, &mut buffers, tally(&data));
                        corrected_tile(decoder, &self.rows(index), decisions)
                    });
                    around.clone_from(&before);
                    if let Some(corrected) = corrected {
                        data = Cow::Owned(corrected);
                        if !is_intact(&data, &mut around, &mut buffers)? {
                            around = before;
                        }
                    }
                }
            }
            are_whole &= is_whole;
            let tile = if is_whole {
                data
            } else {
                let (bits, _) = self.walk(
                    index,
                    &mut around,
                    &mut buffers,
                    TileCopier::new(&data, Some(lost_from)),
                )?;
                for &(place, size) in &bits.filled {
                    for row in filled.chunks_mut(frame.columns).skip(place.row).take(size.rows()) {
                        let end = frame.columns.min(place.column + size.columns());
                        row[place.column..end].fill(true);
                    }
                }
                Cow::Owned(bits.copier.finish())
            };
            if index + 1 < count {
                written.extend(u32::try_from(tile.len()).ok()?.to_be_bytes());
            }
            written.extend(&*tile);
        }
        Some(Tiles {
            data: written,
            filled,
            are_whole,
        })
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
