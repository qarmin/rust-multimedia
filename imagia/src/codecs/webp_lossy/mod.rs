//! VP8 key frame decoder and encoder, vendored from image-webp 0.2.5 (MIT OR Apache-2.0, Copyright the image-rs contributors;
//! licences in `LICENSE_THIRD_PARTY` (image-webp)). Changes: `support.rs` replaces the crate-level error types and byteorder-lite, the
//! benchmark modules are removed, import paths are adapted, and the encoder's RGB to YUV conversion (`yuv.rs`) pads odd and partial-macroblock edges by repeating the last pixel and converts grey values with the luma matrix, `idct4x4` fills a block with only a DC coefficient directly, damage is found and single wrong bits are put right (`faults.rs`, `corrected.rs`, and the tracing of `arithmetic_decoder.rs`), and `decode_frame_with` can skip the loop filter and tells how many bytes were left over, and the normal loop filter and the inverse DCT have SSE2 versions (`loop_filter_sse2.rs`, `transform_sse2.rs`).
//!
//! The decoder itself is ours by now: `reader.rs` reads a whole macroblock on a local copy of the bit reader, and only near the end of a partition, in damaged data and while tracing the bit by bit path of `arithmetic_decoder.rs` is taken, which knows where the data ended; `reconstruct.rs` predicts and adds the residuals in a small work area; rows are filtered and converted (`yuv.rs`) as soon as no later row can change them, so only two rows of macroblocks are kept. The `*_avx2.rs` files have the same steps for a whole macroblock or 32 pixels at once.
//!
//! See LICENSE_THIRD_PARTY.
#![allow(
    dead_code,

    unused,
    missing_docs,
    clippy::all,
    clippy::pedantic,
    clippy::nursery,
    clippy::restriction
)]
use crate::prelude::*;

use core::default::Default;
use support::Read;

use arithmetic_decoder::ArithmeticDecoder;
use common::*;

pub(super) use self::support::ColorType;
use self::support::{DecodingError, LittleEndian, ReadBytesExt};

/// Luma rows above a macroblock row edge that its loop filter and the chroma upsampling can still change: three chroma rows (six luma rows) and one more for the upsampling filter.
const RECONSTRUCTION_REACH: usize = 7;
/// The same as an even number, as pairs of rows share their chroma.
const ROWS_HELD_BACK: usize = RECONSTRUCTION_REACH + 1;
/// The arithmetic decoder loads bytes ahead, so a macroblock decoded while fewer bytes than this were unread may have used bytes of a cut that is only noticed later.
const PARTITION_LOOKAHEAD_BYTES: usize = 12;

mod arithmetic_decoder;
mod arithmetic_encoder;
mod common;
pub(crate) mod corrected;
mod faults;
pub(crate) mod encoder;
mod loop_filter;
#[cfg(target_arch = "x86_64")]
mod loop_filter_avx2;
#[cfg(target_arch = "x86_64")]
mod loop_filter_sse2;
mod prediction;
mod reader;
mod reconstruct;
#[cfg(target_arch = "x86_64")]
mod reconstruct_avx2;
mod support;
mod transform;
#[cfg(target_arch = "x86_64")]
mod transform_avx2;
#[cfg(target_arch = "x86_64")]
mod transform_sse2;
mod yuv;
#[cfg(target_arch = "x86_64")]
mod yuv_avx2;

#[derive(Clone, Copy)]
pub(crate) struct TreeNode {
    pub left: u8,
    pub right: u8,
    pub prob: Prob,
    pub index: u8,
}

impl TreeNode {
    const UNINIT: TreeNode = TreeNode {
        left: 0,
        right: 0,
        prob: 0,
        index: 0,
    };

    const fn prepare_branch(t: i8) -> u8 {
        if t > 0 {
            (t as u8) / 2
        } else {
            let value = -t;
            0x80 | (value as u8)
        }
    }

    pub(crate) const fn value_from_branch(t: u8) -> i8 {
        (t & !0x80) as i8
    }
}

const fn tree_nodes_from<const N: usize, const M: usize>(tree: [i8; N], probs: [Prob; M]) -> [TreeNode; M] {
    if N != 2 * M {
        panic!("invalid tree with probs");
    }
    let mut nodes = [TreeNode::UNINIT; M];
    let mut i = 0;
    while i < M {
        nodes[i].left = TreeNode::prepare_branch(tree[2 * i]);
        nodes[i].right = TreeNode::prepare_branch(tree[2 * i + 1]);
        nodes[i].prob = probs[i];
        nodes[i].index = i as u8;
        i += 1;
    }
    nodes
}

const SEGMENT_TREE_NODE_DEFAULTS: [TreeNode; 3] = tree_nodes_from(SEGMENT_ID_TREE, [255; 3]);

const KEYFRAME_YMODE_NODES: [TreeNode; 4] = tree_nodes_from(KEYFRAME_YMODE_TREE, KEYFRAME_YMODE_PROBS);

const KEYFRAME_BPRED_MODE_NODES: [[[TreeNode; 9]; 10]; 10] = {
    let mut output = [[[TreeNode::UNINIT; 9]; 10]; 10];
    let mut i = 0;
    while i < output.len() {
        let mut j = 0;
        while j < output[i].len() {
            output[i][j] = tree_nodes_from(KEYFRAME_BPRED_MODE_TREE, KEYFRAME_BPRED_MODE_PROBS[i][j]);
            j += 1;
        }
        i += 1;
    }
    output
};

const KEYFRAME_UV_MODE_NODES: [TreeNode; 3] = tree_nodes_from(KEYFRAME_UV_MODE_TREE, KEYFRAME_UV_MODE_PROBS);

type TokenProbTreeNodes = [[[[TreeNode; NUM_DCT_TOKENS - 1]; 3]; 8]; 4];

const COEFF_PROB_NODES: TokenProbTreeNodes = {
    let mut output = [[[[TreeNode::UNINIT; 11]; 3]; 8]; 4];
    let mut i = 0;
    while i < output.len() {
        let mut j = 0;
        while j < output[i].len() {
            let mut k = 0;
            while k < output[i][j].len() {
                output[i][j][k] = tree_nodes_from(DCT_TOKEN_TREE, COEFF_PROBS[i][j][k]);
                k += 1;
            }
            j += 1;
        }
        i += 1;
    }
    output
};

#[derive(Default, Clone, Copy)]
struct MacroBlock {
    bpred: [IntraMode; 16],
    luma_mode: LumaMode,
    chroma_mode: ChromaMode,
    segmentid: u8,
    coeffs_skipped: bool,
    non_zero_dct: bool,
}

/// Info required from a previously decoded macro block in future
/// For the top macroblocks this will be the bottom values, for the left macroblock the right values
#[derive(Default, Clone, Copy)]
struct PreviousMacroBlock {
    bpred: [IntraMode; 4],
    // complexity is laid out like: y2,y,y,y,y,u,u,v,v
    complexity: [u8; 9],
}

/// A Representation of the last decoded video frame
#[derive(Default, Debug, Clone)]
pub struct Frame {
    /// The width of the luma plane
    pub width: u16,

    /// The height of the luma plane
    pub height: u16,

    /// The luma plane of the frame
    pub ybuf: Vec<u8>,

    /// The blue plane of the frame
    pub ubuf: Vec<u8>,

    /// The red plane of the frame
    pub vbuf: Vec<u8>,

    /// The most bytes left over in one of the partitions
    pub(crate) unused_bytes: usize,

    /// Whether data was missing and a part of the picture had to be filled
    has_gaps: bool,

    pub(crate) version: u8,

    /// Indicates whether this frame is a keyframe
    pub keyframe: bool,

    /// Indicates whether this frame is intended for display
    pub for_display: bool,

    // Section 9.2
    /// The pixel type of the frame as defined by Section 9.2
    /// of the VP8 Specification
    pub pixel_type: u8,

    // Section 9.4 and 15
    pub(crate) filter_type: bool, //if true uses simple filter // if false uses normal filter
    pub(crate) filter_level: u8,
    pub(crate) sharpness_level: u8,
}

/// Where the pixels of a picture go: `width * height` of them with 3 or 4 bytes.
pub(crate) enum Output<'a> {
    Rgb(&'a mut [u8]),
    /// Opaque.
    Rgba(&'a mut [u8]),
}

impl Output<'_> {
    /// Converts `rows`.
    fn fill_rows(&mut self, rows: core::ops::Range<usize>, window: &yuv::Window<'_>) {
        let bytes = |bpp: usize| rows.start * window.width * bpp..rows.end * window.width * bpp;
        match self {
            Self::Rgb(out) => yuv::fill_rows::<3>(&mut out[bytes(3)], rows.start, window),
            Self::Rgba(out) => yuv::fill_rows::<4>(&mut out[bytes(4)], rows.start, window),
        }
    }
}

/// VP8 Decoder
///
/// Only decodes keyframes
pub struct Vp8Decoder<R> {
    r: R,
    b: ArithmeticDecoder,

    mbwidth: u16,
    mbheight: u16,

    frame: Frame,

    segments_enabled: bool,
    segments_update_map: bool,
    segment: [Segment; MAX_SEGMENTS],

    loop_filter_adjustments_enabled: bool,
    ref_delta: [i32; 4],
    mode_delta: [i32; 4],

    partitions: [ArithmeticDecoder; 8],
    num_partitions: u8,
    partial: bool,

    segment_tree_nodes: [TreeNode; 3],
    token_probs: Box<TokenProbTreeNodes>,

    // Section 9.11
    prob_skip_false: Option<Prob>,

    top: Vec<PreviousMacroBlock>,
    left: PreviousMacroBlock,

    header_probs: reader::HeaderProbs,
    fast_token_probs: Box<reader::TokenProbs>,
    residuals: Box<reader::Residuals>,
}

impl<R: Read> Vp8Decoder<R> {
    /// Create a new decoder.
    /// The reader must present a raw vp8 bitstream to the decoder
    fn new(r: R) -> Self {
        let f = Frame::default();
        let s = Segment::default();

        Self {
            r,
            b: ArithmeticDecoder::new(),

            mbwidth: 0,
            mbheight: 0,

            frame: f,
            segments_enabled: false,
            segments_update_map: false,
            segment: [s; MAX_SEGMENTS],

            loop_filter_adjustments_enabled: false,
            ref_delta: [0; 4],
            mode_delta: [0; 4],

            partitions: [
                ArithmeticDecoder::new(),
                ArithmeticDecoder::new(),
                ArithmeticDecoder::new(),
                ArithmeticDecoder::new(),
                ArithmeticDecoder::new(),
                ArithmeticDecoder::new(),
                ArithmeticDecoder::new(),
                ArithmeticDecoder::new(),
            ],

            num_partitions: 1,
            partial: false,

            segment_tree_nodes: SEGMENT_TREE_NODE_DEFAULTS,
            token_probs: Box::new(COEFF_PROB_NODES),

            // Section 9.11
            prob_skip_false: None,

            top: Vec::new(),
            left: PreviousMacroBlock::default(),

            header_probs: reader::HeaderProbs {
                segment: None,
                skip: None,
            },
            fast_token_probs: Box::new(reader::token_probs(&COEFF_PROB_NODES)),
            residuals: Box::new(reader::Residuals::new()),
        }
    }

    fn update_token_probabilities(&mut self) -> Result<(), DecodingError> {
        let mut res = self.b.start_accumulated_result();
        for (i, is) in COEFF_UPDATE_PROBS.iter().enumerate() {
            for (j, js) in is.iter().enumerate() {
                for (k, ks) in js.iter().enumerate() {
                    for (t, prob) in ks.iter().enumerate().take(NUM_DCT_TOKENS - 1) {
                        if self.b.read_bool(*prob).or_accumulate(&mut res) {
                            let v = self.b.read_literal(8).or_accumulate(&mut res);
                            self.token_probs[i][j][k][t].prob = v;
                        }
                    }
                }
            }
        }
        self.b.check(res, ())
    }

    fn init_partitions(&mut self, n: usize) -> Result<(), DecodingError> {
        if n > 1 {
            let mut sizes = vec![0; 3 * n - 3];
            if let Err(e) = self.r.read_exact(sizes.as_mut_slice()) {
                if self.partial {
                    return self.init_empty_partitions(0, n);
                }
                return Err(e.into());
            }

            for (i, s) in sizes.chunks(3).enumerate() {
                let size = { s }
                    .read_u24::<LittleEndian>()
                    .expect("Reading from &[u8] can't fail and the chunk is complete");

                let size = size as usize;
                let mut buf = vec![[0; 4]; size.div_ceil(4)];
                let bytes: &mut [u8] = buf.as_mut_slice().as_flattened_mut();
                if self.partial {
                    let mut got = 0;
                    while got < size {
                        match self.r.read(&mut bytes[got..size]) {
                            Ok(0) | Err(_) => break,
                            Ok(read) => got += read,
                        }
                    }
                    buf.truncate(got.div_ceil(4));
                    self.partitions[i].init(buf, got)?;
                    if got < size {
                        return self.init_empty_partitions(i + 1, n);
                    }
                } else {
                    self.r.read_exact(&mut bytes[..size])?;
                    self.partitions[i].init(buf, size)?;
                }
            }
        }

        let mut buf = Vec::new();
        self.r.read_to_end(&mut buf)?;
        let size = buf.len();
        let mut chunks = vec![[0; 4]; size.div_ceil(4)];
        chunks.as_mut_slice().as_flattened_mut()[..size].copy_from_slice(&buf);
        self.partitions[n - 1].init(chunks, size)?;

        Ok(())
    }

    /// The file ends before partitions `from..n` start: they stay empty and their rows are concealed.
    fn init_empty_partitions(&mut self, from: usize, n: usize) -> Result<(), DecodingError> {
        for i in from..n {
            self.partitions[i].init(Vec::new(), 0)?;
        }
        Ok(())
    }

    fn read_quantization_indices(&mut self) -> Result<(), DecodingError> {
        fn dc_quant(index: i32) -> i16 {
            DC_QUANT[index.clamp(0, 127) as usize]
        }

        fn ac_quant(index: i32) -> i16 {
            AC_QUANT[index.clamp(0, 127) as usize]
        }

        let mut res = self.b.start_accumulated_result();

        let yac_abs = self.b.read_literal(7).or_accumulate(&mut res);
        let ydc_delta = self.b.read_optional_signed_value(4).or_accumulate(&mut res);
        let y2dc_delta = self.b.read_optional_signed_value(4).or_accumulate(&mut res);
        let y2ac_delta = self.b.read_optional_signed_value(4).or_accumulate(&mut res);
        let uvdc_delta = self.b.read_optional_signed_value(4).or_accumulate(&mut res);
        let uvac_delta = self.b.read_optional_signed_value(4).or_accumulate(&mut res);

        let n = if self.segments_enabled { MAX_SEGMENTS } else { 1 };
        for i in 0usize..n {
            let base = i32::from(if self.segments_enabled {
                if self.segment[i].delta_values {
                    i16::from(self.segment[i].quantizer_level) + i16::from(yac_abs)
                } else {
                    i16::from(self.segment[i].quantizer_level)
                }
            } else {
                i16::from(yac_abs)
            });

            self.segment[i].ydc = dc_quant(base + ydc_delta);
            self.segment[i].yac = ac_quant(base);

            self.segment[i].y2dc = dc_quant(base + y2dc_delta) * 2;
            // The intermediate result (max`284*155`) can be larger than the `i16` range.
            self.segment[i].y2ac = (i32::from(ac_quant(base + y2ac_delta)) * 155 / 100) as i16;

            self.segment[i].uvdc = dc_quant(base + uvdc_delta);
            self.segment[i].uvac = ac_quant(base + uvac_delta);

            if self.segment[i].y2ac < 8 {
                self.segment[i].y2ac = 8;
            }

            if self.segment[i].uvdc > 132 {
                self.segment[i].uvdc = 132;
            }
        }

        self.b.check(res, ())
    }

    fn read_loop_filter_adjustments(&mut self) -> Result<(), DecodingError> {
        let mut res = self.b.start_accumulated_result();

        if self.b.read_flag().or_accumulate(&mut res) {
            for i in 0usize..4 {
                self.ref_delta[i] = self.b.read_optional_signed_value(6).or_accumulate(&mut res);
            }

            for i in 0usize..4 {
                self.mode_delta[i] = self.b.read_optional_signed_value(6).or_accumulate(&mut res);
            }
        }

        self.b.check(res, ())
    }

    fn read_segment_updates(&mut self) -> Result<(), DecodingError> {
        let mut res = self.b.start_accumulated_result();

        // Section 9.3
        self.segments_update_map = self.b.read_flag().or_accumulate(&mut res);
        let update_segment_feature_data = self.b.read_flag().or_accumulate(&mut res);

        if update_segment_feature_data {
            let segment_feature_mode = self.b.read_flag().or_accumulate(&mut res);

            for segment in self.segment.iter_mut().take(MAX_SEGMENTS) {
                segment.delta_values = !segment_feature_mode;
            }

            for segment in self.segment.iter_mut().take(MAX_SEGMENTS) {
                segment.quantizer_level = self.b.read_optional_signed_value(7).or_accumulate(&mut res) as i8;
            }

            for segment in self.segment.iter_mut().take(MAX_SEGMENTS) {
                segment.loopfilter_level = self.b.read_optional_signed_value(6).or_accumulate(&mut res) as i8;
            }
        }

        if self.segments_update_map {
            for i in 0usize..3 {
                let update = self.b.read_flag().or_accumulate(&mut res);

                let prob = if update {
                    self.b.read_literal(8).or_accumulate(&mut res)
                } else {
                    255
                };
                self.segment_tree_nodes[i].prob = prob;
            }
        }

        self.b.check(res, ())
    }

    fn read_frame_header(&mut self) -> Result<(), DecodingError> {
        let tag = self.r.read_u24::<LittleEndian>()?;

        let keyframe = tag & 1 == 0;
        if !keyframe {
            return Err(DecodingError::UnsupportedFeature("Non-keyframe frames".to_owned()));
        }
        self.frame.keyframe = true;

        self.frame.version = ((tag >> 1) & 7) as u8;
        self.frame.for_display = (tag >> 4) & 1 != 0;

        let first_partition_size = tag >> 5;

        let mut tag = [0u8; 3];
        self.r.read_exact(&mut tag)?;

        if tag != [0x9d, 0x01, 0x2a] {
            return Err(DecodingError::Vp8MagicInvalid(tag));
        }

        let w = self.r.read_u16::<LittleEndian>()?;
        let h = self.r.read_u16::<LittleEndian>()?;

        self.frame.width = w & 0x3FFF;
        self.frame.height = h & 0x3FFF;
        if self.frame.width == 0 || self.frame.height == 0 {
            return Err(DecodingError::InvalidDimensions);
        }

        self.mbwidth = self.frame.width.div_ceil(16);
        self.mbheight = self.frame.height.div_ceil(16);

        // defaults are intra mode DC and complexity 0
        self.top = vec![PreviousMacroBlock::default(); self.mbwidth.into()];
        self.left = PreviousMacroBlock::default();

        // a row of macroblocks and the one above it, which the loop filter and the chroma of the next rows still need
        self.frame.ybuf = vec![0u8; usize::from(self.mbwidth) * 16 * 2 * 16];
        // the loop filter reads 16 bytes of every row of a macroblock
        let chroma_len = usize::from(self.mbwidth) * 8 * 2 * 8 + 8;
        self.frame.ubuf = vec![0u8; chroma_len];
        self.frame.vbuf = vec![0u8; chroma_len];

        let size = first_partition_size as usize;
        let mut buf = vec![[0; 4]; size.div_ceil(4)];
        let bytes: &mut [u8] = buf.as_mut_slice().as_flattened_mut();
        self.r.read_exact(&mut bytes[..size])?;

        // initialise binary decoder
        self.b.init(buf, size)?;

        let mut res = self.b.start_accumulated_result();
        let color_space = self.b.read_literal(1).or_accumulate(&mut res);
        self.frame.pixel_type = self.b.read_literal(1).or_accumulate(&mut res);

        if color_space != 0 {
            return Err(DecodingError::ColorSpaceInvalid(color_space));
        }

        self.segments_enabled = self.b.read_flag().or_accumulate(&mut res);
        if self.segments_enabled {
            self.read_segment_updates()?;
        }

        self.frame.filter_type = self.b.read_flag().or_accumulate(&mut res);
        self.frame.filter_level = self.b.read_literal(6).or_accumulate(&mut res);
        self.frame.sharpness_level = self.b.read_literal(3).or_accumulate(&mut res);

        self.loop_filter_adjustments_enabled = self.b.read_flag().or_accumulate(&mut res);
        if self.loop_filter_adjustments_enabled {
            self.read_loop_filter_adjustments()?;
        }

        let num_partitions = 1 << self.b.read_literal(2).or_accumulate(&mut res) as usize;
        self.b.check(res, ())?;

        self.num_partitions = num_partitions as u8;
        self.init_partitions(num_partitions)?;

        self.read_quantization_indices()?;

        // Refresh entropy probs ?????
        let _ = self.b.read_literal(1);

        self.update_token_probabilities()?;

        let mut res = self.b.start_accumulated_result();
        let mb_no_skip_coeff = self.b.read_literal(1).or_accumulate(&mut res);
        self.prob_skip_false = if mb_no_skip_coeff == 1 {
            Some(self.b.read_literal(8).or_accumulate(&mut res))
        } else {
            None
        };
        self.b.check(res, ())?;
        *self.fast_token_probs = reader::token_probs(&self.token_probs);
        self.header_probs = reader::HeaderProbs {
            segment: (self.segments_enabled && self.segments_update_map).then(|| self.segment_tree_nodes.map(|node| node.prob)),
            skip: self.prob_skip_false,
        };
        Ok(())
    }

    fn read_macroblock_header(&mut self, mbx: usize) -> Result<MacroBlock, DecodingError> {
        if let Some(mb) = reader::read_modes(&mut self.b, &self.header_probs, &mut self.top[mbx], &mut self.left) {
            return Ok(mb);
        }
        let mut mb = MacroBlock::default();
        let mut res = self.b.start_accumulated_result();

        if self.segments_enabled && self.segments_update_map {
            mb.segmentid = (self.b.read_with_tree(&self.segment_tree_nodes)).or_accumulate(&mut res) as u8;
        };

        mb.coeffs_skipped = if let Some(prob) = self.prob_skip_false {
            self.b.read_bool(prob).or_accumulate(&mut res)
        } else {
            false
        };

        // intra prediction
        let luma = (self.b.read_with_tree(&KEYFRAME_YMODE_NODES)).or_accumulate(&mut res);
        mb.luma_mode = LumaMode::from_i8(luma).ok_or(DecodingError::LumaPredictionModeInvalid(luma))?;

        match mb.luma_mode.into_intra() {
            // `LumaMode::B` - This is predicted individually
            None => {
                for y in 0usize..4 {
                    for x in 0usize..4 {
                        let top = self.top[mbx].bpred[x];
                        let left = self.left.bpred[y];
                        let intra = self
                            .b
                            .read_with_tree(&KEYFRAME_BPRED_MODE_NODES[top as usize][left as usize]);
                        let intra = intra.or_accumulate(&mut res);
                        let bmode =
                            IntraMode::from_i8(intra).ok_or(DecodingError::IntraPredictionModeInvalid(intra))?;
                        mb.bpred[x + y * 4] = bmode;

                        self.top[mbx].bpred[x] = bmode;
                        self.left.bpred[y] = bmode;
                    }
                }
            }
            Some(mode) => {
                for i in 0usize..4 {
                    mb.bpred[12 + i] = mode;
                    self.left.bpred[i] = mode;
                }
            }
        }

        let chroma = (self.b.read_with_tree(&KEYFRAME_UV_MODE_NODES)).or_accumulate(&mut res);
        mb.chroma_mode = ChromaMode::from_i8(chroma).ok_or(DecodingError::ChromaPredictionModeInvalid(chroma))?;

        // top should store the bottom of the current bpred, which is the final 4 values
        self.top[mbx].bpred = mb.bpred[12..].try_into().unwrap();

        self.b.check(res, mb)
    }

    fn read_coefficients(
        &mut self,
        block: &mut [i32; 16],
        p: usize,
        plane: Plane,
        complexity: usize,
        dcq: i16,
        acq: i16,
    ) -> Result<bool, DecodingError> {
        // perform bounds checks once up front,
        // so that the compiler doesn't have to insert them in the hot loop below
        assert!(complexity <= 2);

        let first_coeff = if plane == Plane::YCoeff1 { 1usize } else { 0usize };
        let probs = &self.token_probs[plane as usize];
        let decoder = &mut self.partitions[p];
        let mut res = decoder.start_accumulated_result();

        let mut complexity = complexity;
        let mut has_coefficients = false;
        let mut skip = false;

        for i in first_coeff..16usize {
            let band = COEFF_BANDS[i] as usize;
            let tree = &probs[band][complexity];

            let token = decoder
                .read_with_tree_with_first_node(tree, tree[skip as usize])
                .or_accumulate(&mut res);

            let mut abs_value = i32::from(match token {
                DCT_EOB => break,

                DCT_0 => {
                    skip = true;
                    has_coefficients = true;
                    complexity = 0;
                    continue;
                }

                literal @ DCT_1..=DCT_4 => i16::from(literal),

                category @ DCT_CAT1..=DCT_CAT6 => {
                    let probs = PROB_DCT_CAT[(category - DCT_CAT1) as usize];

                    let mut extra = 0i16;

                    for t in probs.iter().copied() {
                        if t == 0 {
                            break;
                        }
                        let b = decoder.read_bool(t).or_accumulate(&mut res);
                        extra = extra + extra + i16::from(b);
                    }

                    i16::from(DCT_CAT_BASE[(category - DCT_CAT1) as usize]) + extra
                }

                c => panic!("unknown token: {c}"),
            });

            skip = false;

            complexity = if abs_value == 0 {
                0
            } else if abs_value == 1 {
                1
            } else {
                2
            };

            if decoder.read_sign().or_accumulate(&mut res) {
                abs_value = -abs_value;
            }

            let zigzag = ZIGZAG[i] as usize;
            block[zigzag] = abs_value * i32::from(if zigzag > 0 { acq } else { dcq });

            has_coefficients = true;
        }

        decoder.check(res, has_coefficients)
    }

    /// The coefficients of a macroblock into [`Self::residuals`], which has to be clear.
    fn read_residual_data(&mut self, mb: &mut MacroBlock, mbx: usize, p: usize) -> Result<(), DecodingError> {
        let sindex = mb.segmentid as usize;
        let contexts = (self.top[mbx].complexity, self.left.complexity);
        if let Some(is_coded) = reader::read_residuals(
            &mut self.partitions[p],
            &self.fast_token_probs,
            &self.segment[sindex],
            mb.luma_mode != LumaMode::B,
            [&mut self.top[mbx].complexity, &mut self.left.complexity],
            &mut self.residuals,
        ) {
            mb.non_zero_dct = is_coded;
            return Ok(());
        }
        (self.top[mbx].complexity, self.left.complexity) = contexts;
        // what the fast attempt left behind must not stay when this one fails
        self.residuals.blocks = [[0; 16]; 24];
        self.residuals.blocks = self.read_residuals_carefully(mb, mbx, p)?;
        self.residuals.mark_blocks();
        Ok(())
    }

    /// For the end of the data and for a traced decoder.
    fn read_residuals_carefully(&mut self, mb: &mut MacroBlock, mbx: usize, p: usize) -> Result<[[i32; 16]; 24], DecodingError> {
        let sindex = mb.segmentid as usize;
        let mut blocks = [[0i32; 16]; 24];
        let mut plane = if mb.luma_mode == LumaMode::B {
            Plane::YCoeff0
        } else {
            Plane::Y2
        };

        if plane == Plane::Y2 {
            let complexity = self.top[mbx].complexity[0] + self.left.complexity[0];
            let mut block = [0i32; 16];
            let dcq = self.segment[sindex].y2dc;
            let acq = self.segment[sindex].y2ac;
            let n = self.read_coefficients(&mut block, p, plane, complexity as usize, dcq, acq)?;

            self.left.complexity[0] = if n { 1 } else { 0 };
            self.top[mbx].complexity[0] = if n { 1 } else { 0 };

            transform::iwht4x4(&mut block);

            for k in 0usize..16 {
                blocks[k][0] = block[k];
            }

            plane = Plane::YCoeff1;
        }

        for y in 0usize..4 {
            let mut left = self.left.complexity[y + 1];
            for x in 0usize..4 {
                let i = x + y * 4;
                let block = &mut blocks[i];

                let complexity = self.top[mbx].complexity[x + 1] + left;
                let dcq = self.segment[sindex].ydc;
                let acq = self.segment[sindex].yac;

                let n = self.read_coefficients(block, p, plane, complexity as usize, dcq, acq)?;

                if block[0] != 0 || n {
                    mb.non_zero_dct = true;
                }

                left = if n { 1 } else { 0 };
                self.top[mbx].complexity[x + 1] = if n { 1 } else { 0 };
            }

            self.left.complexity[y + 1] = left;
        }

        plane = Plane::Chroma;

        for &j in &[5usize, 7usize] {
            for y in 0usize..2 {
                let mut left = self.left.complexity[y + j];

                for x in 0usize..2 {
                    let i = x + y * 2 + if j == 5 { 16 } else { 20 };
                    let block = &mut blocks[i];

                    let complexity = self.top[mbx].complexity[x + j] + left;
                    let dcq = self.segment[sindex].uvdc;
                    let acq = self.segment[sindex].uvac;

                    let n = self.read_coefficients(block, p, plane, complexity as usize, dcq, acq)?;
                    if block[0] != 0 || n {
                        mb.non_zero_dct = true;
                    }

                    left = if n { 1 } else { 0 };
                    self.top[mbx].complexity[x + j] = if n { 1 } else { 0 };
                }

                self.left.complexity[y + j] = left;
            }
        }

        Ok(blocks)
    }

    /// Does loop filtering on the macroblock, which is in the second half of the window
    fn loop_filter(&mut self, mbx: usize, mby: usize, mb: &MacroBlock) {
        let luma_w = self.mbwidth as usize * 16;
        let chroma_w = self.mbwidth as usize * 8;

        let (filter_level, interior_limit, hev_threshold) = self.calculate_filter_parameters(mb);

        if filter_level > 0 {
            let mbedge_limit = (filter_level + 2) * 2 + interior_limit;
            let sub_bedge_limit = (filter_level * 2) + interior_limit;

            // we skip subblock filtering if the coding mode isn't B_PRED and there's no DCT coefficient coded
            let do_subblock_filtering = mb.luma_mode == LumaMode::B || (!mb.coeffs_skipped && mb.non_zero_dct);

            #[cfg(target_arch = "x86_64")]
            if !self.frame.filter_type && crate::cpu::cpu_has!("avx2") {
                let limits = |kind: loop_filter::EdgeKind, edge_limit: u8| loop_filter::Limits { kind, hev_threshold, interior_limit, edge_limit };
                let target = loop_filter_avx2::Target {
                    y: &mut self.frame.ybuf,
                    u: &mut self.frame.ubuf,
                    v: &mut self.frame.vbuf,
                    luma_at: 16 * luma_w + mbx * 16,
                    luma_stride: luma_w,
                    chroma_at: 8 * chroma_w + mbx * 8,
                    chroma_stride: chroma_w,
                };
                let edges = loop_filter_avx2::Edges {
                    left: mbx > 0,
                    top: mby > 0,
                    outer: limits(loop_filter::EdgeKind::Macroblock, mbedge_limit),
                    inner: do_subblock_filtering.then(|| limits(loop_filter::EdgeKind::Subblock, sub_bedge_limit)),
                };
                // SAFETY: AVX2 was detected on this processor.
                unsafe { loop_filter_avx2::filter_macroblock(target, edges) }
                return;
            }

            //filter across left of macroblock
            if mbx > 0 {
                //simple loop filtering
                if self.frame.filter_type {
                    for y in 0usize..16 {
                        let y0 = 16 + y;
                        let x0 = mbx * 16;

                        loop_filter::simple_segment_horizontal(
                            mbedge_limit,
                            &mut self.frame.ybuf[y0 * luma_w + x0 - 4..][..8],
                        );
                    }
                } else {
                    let limits = loop_filter::Limits { kind: loop_filter::EdgeKind::Macroblock, hev_threshold, interior_limit, edge_limit: mbedge_limit };
                    loop_filter::vertical_edge_luma(limits, &mut self.frame.ybuf, 16 * luma_w + mbx * 16, luma_w);
                    let at = 8 * chroma_w + mbx * 8;
                    loop_filter::vertical_edge_chroma(limits, &mut self.frame.ubuf, &mut self.frame.vbuf, at, chroma_w);
                }
            }

            //filter across vertical subblocks in macroblock
            if do_subblock_filtering {
                if self.frame.filter_type {
                    for x in (4usize..16 - 1).step_by(4) {
                        for y in 0..16 {
                            let y0 = 16 + y;
                            let x0 = mbx * 16 + x;

                            loop_filter::simple_segment_horizontal(
                                sub_bedge_limit,
                                &mut self.frame.ybuf[y0 * luma_w + x0 - 4..][..8],
                            );
                        }
                    }
                } else {
                    let limits = loop_filter::Limits { kind: loop_filter::EdgeKind::Subblock, hev_threshold, interior_limit, edge_limit: sub_bedge_limit };
                    for x in (4usize..16 - 3).step_by(4) {
                        loop_filter::vertical_edge_luma(limits, &mut self.frame.ybuf, 16 * luma_w + mbx * 16 + x, luma_w);
                    }
                    let at = 8 * chroma_w + mbx * 8 + 4;
                    loop_filter::vertical_edge_chroma(limits, &mut self.frame.ubuf, &mut self.frame.vbuf, at, chroma_w);
                }
            }

            //filter across top of macroblock
            if mby > 0 {
                if self.frame.filter_type {
                    for x in 0usize..16 {
                        let y0 = 16;
                        let x0 = mbx * 16 + x;

                        loop_filter::simple_segment_vertical(
                            mbedge_limit,
                            &mut self.frame.ybuf[..],
                            y0 * luma_w + x0,
                            luma_w,
                        );
                    }
                } else {
                    //if bottom macroblock, can only filter if there is 3 pixels below
                    let limits = loop_filter::Limits { kind: loop_filter::EdgeKind::Macroblock, hev_threshold, interior_limit, edge_limit: mbedge_limit };
                    loop_filter::horizontal_edge_luma(limits, &mut self.frame.ybuf, 16 * luma_w + mbx * 16, luma_w);
                    let at = 8 * chroma_w + mbx * 8;
                    loop_filter::horizontal_edge_chroma(limits, &mut self.frame.ubuf, &mut self.frame.vbuf, at, chroma_w);
                }
            }

            //filter across horizontal subblock edges within the macroblock
            if do_subblock_filtering {
                if self.frame.filter_type {
                    for y in (4usize..16 - 1).step_by(4) {
                        for x in 0..16 {
                            let y0 = 16 + y;
                            let x0 = mbx * 16 + x;

                            loop_filter::simple_segment_vertical(
                                sub_bedge_limit,
                                &mut self.frame.ybuf[..],
                                y0 * luma_w + x0,
                                luma_w,
                            );
                        }
                    }
                } else {
                    let limits = loop_filter::Limits { kind: loop_filter::EdgeKind::Subblock, hev_threshold, interior_limit, edge_limit: sub_bedge_limit };
                    for y in (4usize..16 - 3).step_by(4) {
                        loop_filter::horizontal_edge_luma(limits, &mut self.frame.ybuf, (16 + y) * luma_w + mbx * 16, luma_w);
                    }
                    let at = (8 + 4) * chroma_w + mbx * 8;
                    loop_filter::horizontal_edge_chroma(limits, &mut self.frame.ubuf, &mut self.frame.vbuf, at, chroma_w);
                }
            }
        }
    }

    //return values are the filter level, interior limit and hev threshold
    fn calculate_filter_parameters(&self, macroblock: &MacroBlock) -> (u8, u8, u8) {
        let segment = self.segment[macroblock.segmentid as usize];
        let mut filter_level = i32::from(self.frame.filter_level);

        // if frame level filter level is 0, we must skip loop filter
        if filter_level == 0 {
            return (0, 0, 0);
        }

        if self.segments_enabled {
            if segment.delta_values {
                filter_level += i32::from(segment.loopfilter_level);
            } else {
                filter_level = i32::from(segment.loopfilter_level);
            }
        }

        filter_level = filter_level.clamp(0, 63);

        if self.loop_filter_adjustments_enabled {
            filter_level += self.ref_delta[0];
            if macroblock.luma_mode == LumaMode::B {
                filter_level += self.mode_delta[0];
            }
        }

        let filter_level = filter_level.clamp(0, 63) as u8;

        //interior limit
        let mut interior_limit = filter_level;

        if self.frame.sharpness_level > 0 {
            interior_limit >>= if self.frame.sharpness_level > 4 { 2 } else { 1 };

            if interior_limit > 9 - self.frame.sharpness_level {
                interior_limit = 9 - self.frame.sharpness_level;
            }
        }

        if interior_limit == 0 {
            interior_limit = 1;
        }

        // high edge variance threshold
        let hev_threshold = if filter_level >= 40 {
            2
        } else if filter_level >= 15 {
            1
        } else {
            0
        };

        (filter_level, interior_limit, hev_threshold)
    }

    /// Decodes the frame into `output`; with `partial` a truncated or damaged macroblock stream keeps the
    /// macroblocks read so far and fills the rest with mid gray. Without the loop filter (libwebp's `bypass_filtering`), which smooths block
    /// edges that a picture shrunk to an eighth averages away, it takes about a quarter less time.
    pub fn decode_frame(r: R, output: Output<'_>, partial: bool, loop_filter: bool) -> Result<Frame, DecodingError> {
        let mut decoder = Self::new(r);
        decoder.partial = partial;
        decoder.decode_frame_(output, partial, loop_filter, None)
    }

    /// [`Self::decode_frame`] `partial` for a frame that is likely damaged: what follows a fault is not shown, when more than
    /// `flush_bytes` are left over or some are missing.
    pub fn decode_damaged_frame(r: R, mut output: Output<'_>, loop_filter: bool, flush_bytes: usize) -> Result<Frame, DecodingError>
    where
        R: Clone,
    {
        let first = match &mut output {
            Output::Rgb(pixels) => Output::Rgb(pixels),
            Output::Rgba(pixels) => Output::Rgba(pixels),
        };
        let frame = Self::decode_frame(r.clone(), first, true, loop_filter)?;
        if !frame.has_gaps && frame.unused_bytes <= flush_bytes {
            return Ok(frame);
        }
        let loss = Self::find_loss(r.clone(), flush_bytes)?;
        if loss.modes == 0 || loss.tokens[0] == 0 {
            return Err(DecodingError::BitStreamError);
        }
        let mut decoder = Self::new(r);
        decoder.partial = true;
        decoder.decode_frame_(output, true, loop_filter, Some(loss))
    }

    fn clear_complexity(&mut self, mb: &MacroBlock, mbx: usize) {
        if mb.luma_mode != LumaMode::B {
            self.left.complexity[0] = 0;
            self.top[mbx].complexity[0] = 0;
        }

        for i in 1usize..9 {
            self.left.complexity[i] = 0;
            self.top[mbx].complexity[i] = 0;
        }
    }

    /// The last row of macroblocks in the window, gray from column `read` on, is filtered and everything above it that no longer changes
    /// converted. Then the window moves on.
    fn finish_row(&mut self, mby: usize, row: &[MacroBlock], loop_filter: bool, output: &mut Output<'_>) {
        let columns = usize::from(self.mbwidth);
        for (plane, size) in [(&mut self.frame.ybuf, 16), (&mut self.frame.ubuf, 8), (&mut self.frame.vbuf, 8)] {
            if row.len() == columns {
                break;
            }
            for line in plane[size * size * columns..].chunks_exact_mut(size * columns).take(size) {
                line[size * row.len()..].fill(128);
            }
        }
        if loop_filter {
            for (mbx, mb) in row.iter().enumerate() {
                self.loop_filter(mbx, mby, mb);
            }
        }
        let (width, height) = (usize::from(self.frame.width), usize::from(self.frame.height));
        let window = yuv::Window {
            planes: [&self.frame.ybuf, &self.frame.ubuf, &self.frame.vbuf],
            stride: 16 * columns,
            first: 16 * mby as isize - 16,
            width,
            height,
        };
        let is_last = mby + 1 == usize::from(self.mbheight);
        let end = if is_last { height } else { 16 * mby + 16 - ROWS_HELD_BACK };
        output.fill_rows((16 * mby).saturating_sub(ROWS_HELD_BACK)..end, &window);
        for (plane, size) in [(&mut self.frame.ybuf, 16), (&mut self.frame.ubuf, 8), (&mut self.frame.vbuf, 8)] {
            let len = size * size * columns;
            plane.copy_within(len..2 * len, 0);
        }
    }

    fn decode_frame_(mut self, mut output: Output<'_>, partial: bool, loop_filter: bool, loss: Option<faults::Loss>) -> Result<Frame, DecodingError> {
        self.read_frame_header()?;

        let mut reconstruction = reconstruct::Reconstruction::new(usize::from(self.mbwidth));
        let mut dead = [false; 8];
        let mut first_bad_row = None::<usize>;
        let mut header_suspect = None::<usize>;
        let mut suspect = [None::<usize>; 8];
        let mut note_bad = |first_bad_row: &mut Option<usize>, row: usize| *first_bad_row = Some(first_bad_row.map_or(row, |first| first.min(row)));
        let mut row = Vec::with_capacity(usize::from(self.mbwidth));
        let mut decoded = 0;
        'rows: for mby in 0..self.mbheight as usize {
            let p = mby % self.num_partitions as usize;
            self.left = PreviousMacroBlock::default();

            for mbx in 0..self.mbwidth as usize {
                if let Some(loss) = loss {
                    let index = mby * self.mbwidth as usize + mbx;
                    if index >= loss.modes {
                        note_bad(&mut first_bad_row, mby);
                        break 'rows;
                    }
                    // with a single partition nothing behind the fault is known
                    if index >= loss.tokens[p] && self.num_partitions == 1 {
                        note_bad(&mut first_bad_row, mby);
                        break 'rows;
                    }
                    if index >= loss.tokens[p] && !dead[p] {
                        dead[p] = true;
                        note_bad(&mut first_bad_row, mby);
                    }
                }
                let mut mb = match self.read_macroblock_header(mbx) {
                    Ok(mb) => mb,
                    Err(_) if partial && decoded > 0 => {
                        note_bad(&mut first_bad_row, header_suspect.map_or(mby, |index| index / self.mbwidth as usize));
                        break 'rows;
                    }
                    Err(e) => return Err(e),
                };
                if header_suspect.is_none() && self.b.unread_bytes() < PARTITION_LOOKAHEAD_BYTES {
                    header_suspect = Some(mby * self.mbwidth as usize + mbx);
                }
                // A damaged residual partition leaves its rows predicted without residuals; the modes still come from the first partition
                if mb.coeffs_skipped || dead[p] {
                    self.clear_complexity(&mb, mbx);
                } else {
                    match self.read_residual_data(&mut mb, mbx, p) {
                        Ok(()) => {}
                        Err(_) if partial && decoded > 0 => {
                            dead[p] = true;
                            note_bad(&mut first_bad_row, suspect[p].map_or(mby, |index| index / self.mbwidth as usize));
                            self.residuals.clear();
                            self.clear_complexity(&mb, mbx);
                        }
                        Err(e) => return Err(e),
                    }
                };
                if suspect[p].is_none() && self.partitions[p].unread_bytes() < PARTITION_LOOKAHEAD_BYTES {
                    suspect[p] = Some(mby * self.mbwidth as usize + mbx);
                }

                reconstruction.macroblock((mbx, mby), &mb, &self.residuals, &mut self.frame);
                self.residuals.clear();
                row.push(mb);
                decoded += 1;
            }
            self.finish_row(mby, &row, loop_filter, &mut output);
            row.clear();
        }

        let residuals = &self.partitions[..usize::from(self.num_partitions)];
        self.frame.unused_bytes = residuals
            .iter()
            .map(ArithmeticDecoder::unused_bytes)
            .fold(self.b.unused_bytes(), usize::max);

        for mby in decoded / usize::from(self.mbwidth)..usize::from(self.mbheight) {
            self.finish_row(mby, &row, loop_filter, &mut output);
            row.clear();
        }
        if partial {
            let first_bad_row = first_bad_row.or((decoded < self.mbwidth as usize * self.mbheight as usize).then(|| decoded / self.mbwidth as usize));
            self.frame.has_gaps = first_bad_row.is_some();
            if let Some(row) = first_bad_row {
                let height = usize::from(self.frame.height);
                crate::report::record_rows((row * 16).saturating_sub(RECONSTRUCTION_REACH).min(height), height);
            }
        }

        Ok(self.frame)
    }
}

#[cfg(test)]
mod partition_tests {
    use super::{ColorType, DecodingError, Output, Vp8Decoder};
    use super::encoder::encode_frame_lossy_partitions;

    const WIDTH: usize = 64;
    const HEIGHT: usize = 128;

    fn frame(partitions: usize) -> Vec<u8> {
        let (w, h) = (WIDTH, HEIGHT);
        let rgb: Vec<u8> = (0..w * h * 3)
            .map(|i| ((i / 3 % w * 3 + i / 3 / w * 2 + i % 3 * 50) ^ (i as u64 * 2_654_435_761 >> 27) as usize) as u8)
            .collect();
        let mut out = Vec::new();
        encode_frame_lossy_partitions(&mut out, &rgb, w as u32, h as u32, ColorType::Rgb8, 80, partitions).unwrap();
        out
    }

    fn decode(data: &[u8], partial: bool) -> Result<Vec<u8>, DecodingError> {
        let mut pixels = vec![0; WIDTH * HEIGHT * 3];
        Vp8Decoder::decode_frame(data, Output::Rgb(&mut pixels), partial, true)?;
        Ok(pixels)
    }

    #[test]
    fn a_cut_in_an_earlier_partition_keeps_the_other_rows() {
        let data = frame(4);
        let first = (u32::from_le_bytes([data[0], data[1], data[2], 0]) >> 5) as usize;
        let sizes = 10 + first;
        let size = |i: usize| u32::from_le_bytes([data[sizes + 3 * i], data[sizes + 3 * i + 1], data[sizes + 3 * i + 2], 0]) as usize;
        let second = sizes + 9 + size(0);
        let cut = second + size(1) / 2;
        let whole = decode(&data, false).unwrap();
        assert!(decode(&data[..cut], false).is_err());
        let partial = decode(&data[..cut], true).unwrap();
        let unchanged = (16 - super::RECONSTRUCTION_REACH) * WIDTH * 3;
        assert!(whole[..unchanged] == partial[..unchanged]);
        assert!(whole != partial);
    }

    #[test]
    fn partitions_do_not_change_the_picture() {
        let single = decode(&frame(1), false).unwrap();
        for n in [2, 4, 8] {
            let split = decode(&frame(n), false).unwrap();
            assert!(single == split);
        }
    }
}
