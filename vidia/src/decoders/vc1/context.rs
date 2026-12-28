//! Decoding the slices of one picture or field.

use super::{
    Part, TABLES,
    coefficients::PlainSizes,
    deblock::{Deblocking, Rule},
    frame::{Coding, FrameHeader, Kind},
    header::{Parsed, Sequence, Tools, malformed},
    macroblock::{References, SliceDecoder},
    picture::{Picture, PictureReader, Smoothing},
    smooth,
    workspace::Workspace,
};
use crate::decoders::common::blocks::{bits::BitReader, picture::Plane};

/// Settings and data of the frame that is decoded.
pub(super) struct Context<'a> {
    pub(super) sequence: &'a Sequence,
    pub(super) tools: &'a Tools,
    pub(super) parts: &'a [Part<'a>],
}

/// Where a picture is decoded to.
pub(super) struct Target<'t> {
    pub(super) work: &'t mut Workspace,
    pub(super) planes: &'t mut [Plane; 3],
    /// In macroblocks.
    pub(super) size: (usize, usize),
    pub(super) rounds_down: bool,
}

impl Context<'_> {
    /// Decodes a frame or field from the parts in `range`, of which the first one is read up to the end of its header.
    pub(super) fn decode(
        &self,
        bits: BitReader<'_>,
        header: &FrameHeader,
        picture: &Picture,
        references: References<'_>,
        target: Target<'_>,
        range: std::ops::Range<usize>,
    ) -> Parsed<()> {
        const ADDRESS_BITS: u32 = 9;
        let Target {
            work,
            planes,
            size,
            rounds_down,
        } = target;
        let has_samples = !planes[0].samples.is_empty();
        let smooths = has_samples && !matches!(picture.smoothing, Smoothing::None);
        work.reset(size, smooths);
        // rows of a second field are counted on from those of the first one
        let row_offset = if range.start == 0 { 0 } else { size.1 };
        let slices: Vec<_> = self.parts[range].iter().skip(1).filter(|part| part.is_slice).collect();
        let mut result = Ok(());
        let mut starts = Vec::with_capacity(slices.len() + 1);
        starts.push((0, bits));
        for part in &slices {
            let mut bits = BitReader::new(&part.data);
            let row = (bits.read(ADDRESS_BITS) as usize).wrapping_sub(row_offset);
            let is_next = starts.last().is_some_and(|&(last, _)| row > last) && row < size.1;
            if !is_next {
                result = result.and(malformed("position of a VC-1 slice"));
                continue;
            }
            if bits.flag() {
                self.skip_header(&mut bits, header, size, row_offset > 0)?;
            }
            starts.push((row, bits));
        }
        for (index, (first_row, bits)) in starts.iter().enumerate() {
            work.slice_starts[*first_row] = true;
            let end = starts.get(index + 1).map_or(size.1, |&(row, _)| row);
            let mut decoder = SliceDecoder {
                tables: &TABLES,
                sequence: self.sequence,
                tools: self.tools,
                header,
                picture,
                references,
                rounds_down,
                work: &mut *work,
                planes: &mut *planes,
                bits: bits.clone(),
                sizes: PlainSizes::default(),
                first_row: *first_row,
                place: (0, 0),
            };
            result = result.and(decoder.decode(end));
        }
        if smooths {
            smooth::smooth_picture(work, planes, picture.coding == Coding::InterlacedFrame);
        }
        if has_samples && self.tools.loop_filter {
            let rule = match (picture.kind, picture.coding) {
                (Kind::Predicted, _) => Rule::Differences,
                (Kind::Bidirectional, Coding::Fields) => Rule::Parts,
                _ => Rule::Blocks,
            };
            let filter = Deblocking {
                work,
                profile: self.sequence.profile,
                rule,
                quantizer: picture.quantizer,
            };
            if picture.coding == Coding::InterlacedFrame {
                filter.filter_interlaced(planes);
            } else {
                filter.filter(planes);
            }
        }
        result
    }

    /// Slices may repeat the header of their picture.
    fn skip_header(
        &self,
        bits: &mut BitReader<'_>,
        header: &FrameHeader,
        size: (usize, usize),
        is_second: bool,
    ) -> Parsed<()> {
        let mut again = FrameHeader::parse_advanced(bits, self.sequence, self.tools)?;
        let Some(kinds) = again.kinds.filter(|_| again.coding == header.coding) else {
            return malformed("VC-1 slice header");
        };
        let kind = kinds[usize::from(is_second)];
        PictureReader {
            bits,
            tables: &TABLES,
            sequence: self.sequence,
            tools: self.tools,
            size,
        }
        .read(&mut again, kind)
        .map(drop)
    }
}
