//! Decoding all tiles of a frame, on one or on several threads.

use std::{
    ops::Range,
    sync::{Mutex, MutexGuard, PoisonError},
};

use super::{
    block::SUPERBLOCK,
    decoded::Decoded,
    header::Format,
    inter::Source,
    parser::{AboveContexts, FrameContext, LeftContexts, Parser},
    picture::Sample,
    tile::{self, Buffers, TileDecoder},
};
use crate::decoders::common::{bool_decoder::BoolDecoder, interrupt, parallel};

/// Bytes of the size in front of all tiles but the last.
pub(super) const TILE_SIZE_BYTES: usize = 4;

/// Buffers that frames use again.
#[derive(Default)]
pub(super) struct Kept<S: Sample> {
    tile: Buffers<S>,
    /// Where the threads decode single columns of tiles, one for each of them.
    parts: Vec<Part<S>>,
}

struct Part<S: Sample> {
    decoded: Decoded<S>,
    buffers: Buffers<S>,
}

/// The data of a tile and its number in the frame.
pub(super) type Tile<'a> = (usize, &'a [u8]);

/// The part of the frame that a tile covers, in 8x8 units.
pub(super) fn tile_range(index: usize, count_log2: usize, length: usize) -> Range<usize> {
    let superblocks = length.div_ceil(SUPERBLOCK);
    let start = |index: usize| (((index * superblocks) >> count_log2) * SUPERBLOCK).min(length);
    start(index)..start(index + 1)
}

/// Starts to read entropy coded data, whose first bit has to be zero.
pub(super) fn open_bits(data: &[u8]) -> Option<BoolDecoder<'_>> {
    let mut bits = BoolDecoder::new(data);
    (!data.is_empty() && !bits.flag()).then_some(bits)
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Finds the tiles in the data of a frame. Without all of them there is an error too.
pub(super) fn split_tiles(mut data: &[u8], count: usize) -> (Vec<Tile<'_>>, Option<&'static str>) {
    let mut tiles = Vec::with_capacity(count);
    for index in 0..count - 1 {
        let Some((part, rest)) = data
            .split_first_chunk::<TILE_SIZE_BYTES>()
            .and_then(|(size, rest)| rest.split_at_checked(u32::from_be_bytes(*size) as usize))
        else {
            return (tiles, Some("size of a VP9 tile"));
        };
        data = rest;
        tiles.push((index, part));
    }
    tiles.push((count - 1, data));
    (tiles, None)
}

/// Decodes all tiles and returns the first thing that is wrong with them. Tiles next to each other do not depend on
/// each other, so that several threads can decode them, each to a picture of its own.
pub(super) fn decode_tiles<S: Sample>(
    data: &[u8],
    frame: &FrameContext<'_>,
    format: Format,
    sources: &[Option<Source<'_, S>>; 3],
    decoded: &mut Decoded<S>,
    kept: &mut Kept<S>,
    threads: usize,
) -> Option<&'static str> {
    let header = frame.header;
    let columns_log2 = header.tile_columns_log2;
    let columns = 1 << columns_log2;
    let (tiles, missing) = split_tiles(data, columns << header.tile_rows_log2);
    let has_samples = !decoded.planes[0].samples.is_empty();
    let quantizers = tile::quantizers(&header.quantization, frame.segmentation, format.bit_depth);
    let decode_column = |column: usize, decoded: &mut Decoded<S>, buffers: &mut Buffers<S>| {
        let mut above = AboveContexts::new(frame.columns);
        let mut first_fault = None;
        for &(index, data) in tiles.iter().filter(|(index, _)| index % columns == column) {
            let fault = if let Some(bits) = open_bits(data) {
                let mut decoder = TileDecoder {
                    parser: Parser {
                        frame,
                        bits,
                        counts: &mut decoded.counts,
                        blocks: &mut decoded.blocks,
                        segments: &mut decoded.segments,
                        above: &mut above,
                        left: LeftContexts::default(),
                        columns: tile_range(column, columns_log2, frame.columns),
                        fault: None,
                    },
                    format,
                    planes: &mut decoded.planes,
                    sources,
                    quantizers: &quantizers,
                    has_samples,
                    buffers,
                    known: &mut decoded.known,
                };
                let fault = decoder.run(tile_range(index / columns, header.tile_rows_log2, frame.rows));
                fault.or((!decoder.parser.bits.is_at_end()).then_some("data of a VP9 tile"))
            } else {
                Some("start of a VP9 tile")
            };
            first_fault = first_fault.or(fault.map(|fault| (index, fault)));
        }
        first_fault
    };
    let faults = if threads > 1 && columns > 1 && has_samples {
        let segments = decoded.segments.clone();
        let threads = threads.min(columns);
        kept.parts.truncate(threads);
        kept.parts.retain(|part| part.decoded.fits(decoded));
        while kept.parts.len() < threads {
            kept.parts.push(Part {
                decoded: Decoded::new(header.size, &format, segments.clone(), true),
                buffers: Buffers::default(),
            });
        }
        let decoded = Mutex::new(decoded);
        let free = Mutex::new(&mut kept.parts);
        parallel::map(threads, (0..columns).collect(), |column| {
            if interrupt::requested() {
                return None;
            }
            let mut part = lock(&free).pop().expect("one part for every thread");
            let columns = tile_range(column, columns_log2, frame.columns);
            part.decoded.reset(&columns, frame.columns, &format, &segments);
            let fault = decode_column(column, &mut part.decoded, &mut part.buffers);
            if !interrupt::requested() {
                lock(&decoded).take_columns(&part.decoded, columns, frame.columns, &format);
            }
            lock(&free).push(part);
            fault
        })
    } else {
        if has_samples {
            kept.parts.clear();
        }
        (0..columns)
            .map(|column| decode_column(column, decoded, &mut kept.tile))
            .collect()
    };
    let first_fault = faults.into_iter().flatten().min_by_key(|&(index, _)| index);
    first_fault.map(|(_, fault)| fault).or(missing)
}
