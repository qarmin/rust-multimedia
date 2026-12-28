//! Encoding of HEVC: parameter sets and headers of slices from what the driver says that the hardware does.
//!
//! The structures of libva leave out how many bits the order of a picture has and where its references are told, so the
//! headers of the slices are written here, and drivers that take none are refused.

mod headers;

use self::headers::{SliceKind, Stream, UNIT_KEY, UNIT_TRAILING};
use super::{Places, StreamCodec};
use crate::{
    decoders::common::error::Result,
    encoders::common::{Codec, EncoderConfig, Look},
    hw::{
        decoder::refused,
        encoder::Planned,
        packets,
        plain::{Bits, Plain},
        units::with_start_code,
        vaapi::{
            display::Commands,
            ffi::{
                VA_ENC_PACKED_HEADER_PICTURE, VA_ENC_PACKED_HEADER_SEQUENCE, VA_ENC_PACKED_HEADER_SLICE,
                VA_FEATURE_REQUIRED, VA_INVALID_SURFACE, VA_PICTURE_HEVC_INVALID, VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE,
                VA_PREDICTION_DIRECTION_BI_NOT_EMPTY, VAConfigAttribEncHEVCBlockSizes, VAConfigAttribEncHEVCFeatures,
                VAConfigAttribEncPackedHeaders, VAConfigAttribPredictionDirection, VAConfigAttribType,
                VAEncPackedHeaderPicture, VAEncPackedHeaderSequence, VAEncPackedHeaderSlice,
                VAEncPictureParameterBufferHEVC, VAEncPictureParameterBufferType, VAEncSequenceParameterBufferHEVC,
                VAEncSequenceParameterBufferType, VAEncSliceParameterBufferHEVC, VAEncSliceParameterBufferType,
                VAPictureHEVC, enc_picture_parameter_buffer_hevc_pic_fields as pic,
                enc_sequence_parameter_buffer_hevc_seq_fields as seq,
                enc_slice_parameter_buffer_hevc_slice_fields as slice_fields,
            },
        },
    },
};

const NEUTRAL_QP: u8 = 26;
/// Surfaces are made of whole blocks of this size at least.
const SMALLEST_ALIGNMENT: u32 = 16;
/// Marks that no picture gives its vectors.
const NOT_COLLOCATED: u8 = 0xFF;
const CODING_TYPE_I: u32 = 1;
const CODING_TYPE_P: u32 = 2;
/// `MaxNumMergeCand`, the largest there is.
const MERGE_CANDIDATES: u8 = 5;

/// Places in the value of `VAConfigAttribEncHEVCFeatures`; the names are those of `VAConfigAttribValEncHEVCFeatures`.
mod feature {
    use super::Bits;

    pub(super) const SEPARATE_COLOUR_PLANES: Bits = Bits::new(0, 2);
    pub(super) const SCALING_LISTS: Bits = Bits::new(2, 2);
    pub(super) const AMP: Bits = Bits::new(4, 2);
    pub(super) const SAO: Bits = Bits::new(6, 2);
    pub(super) const PCM: Bits = Bits::new(8, 2);
    pub(super) const TEMPORAL_MVP: Bits = Bits::new(10, 2);
    pub(super) const STRONG_INTRA_SMOOTHING: Bits = Bits::new(12, 2);
    pub(super) const DEPENDENT_SLICES: Bits = Bits::new(14, 2);
    pub(super) const SIGN_DATA_HIDING: Bits = Bits::new(16, 2);
    pub(super) const CONSTRAINED_INTRA_PRED: Bits = Bits::new(18, 2);
    pub(super) const TRANSFORM_SKIP: Bits = Bits::new(20, 2);
    pub(super) const CU_QP_DELTA: Bits = Bits::new(22, 2);
    pub(super) const WEIGHTED_PREDICTION: Bits = Bits::new(24, 2);
    pub(super) const TRANSQUANT_BYPASS: Bits = Bits::new(26, 2);
    pub(super) const DEBLOCKING_FILTER_DISABLE: Bits = Bits::new(28, 2);
}

/// Places in the value of `VAConfigAttribEncHEVCBlockSizes`, all as logarithms but for the depths.
mod block {
    use super::Bits;

    pub(super) const LARGEST_TREE_MINUS3: Bits = Bits::new(0, 2);
    pub(super) const SMALLEST_CODING_MINUS3: Bits = Bits::new(4, 2);
    pub(super) const LARGEST_TRANSFORM_MINUS2: Bits = Bits::new(6, 2);
    pub(super) const SMALLEST_TRANSFORM_MINUS2: Bits = Bits::new(8, 2);
    pub(super) const DEPTH_INTER: Bits = Bits::new(10, 2);
    pub(super) const DEPTH_INTRA: Bits = Bits::new(14, 2);
}

pub(super) struct Hevc {
    stream: Stream,
    keyframe_interval: u32,
    /// Headers that the driver takes, `VA_ENC_PACKED_HEADER_...`.
    headers: u32,
}

/// The tools of the stream: what always pays when it is there, and what the hardware cannot leave out.
fn tools(features: u32, sizes: u32) -> Result<headers::Tools> {
    const NEVER_USED: [(Bits, &str); 7] = [
        (feature::SEPARATE_COLOUR_PLANES, "separate planes"),
        (feature::SCALING_LISTS, "matrices"),
        (feature::PCM, "uncompressed blocks"),
        (feature::DEPENDENT_SLICES, "dependent slices"),
        (feature::WEIGHTED_PREDICTION, "weights"),
        (feature::TRANSQUANT_BYPASS, "lossless blocks"),
        (feature::DEBLOCKING_FILTER_DISABLE, "pictures without filter"),
    ];
    if let Some((_, name)) = NEVER_USED
        .iter()
        .find(|(place, _)| place.read(features) == VA_FEATURE_REQUIRED)
    {
        return Err(refused(format_args!("the encoder for HEVC asks for {name}")));
    }
    // the other values are 0 for what is not there and 1 for what may be used
    let can = |place: Bits| place.read(features) != 0;
    let must = |place: Bits| place.read(features) == VA_FEATURE_REQUIRED;
    let tools = headers::Tools {
        log2_tree: block::LARGEST_TREE_MINUS3.read(sizes) + 3,
        log2_smallest_coding: block::SMALLEST_CODING_MINUS3.read(sizes) + 3,
        log2_largest_transform: block::LARGEST_TRANSFORM_MINUS2.read(sizes) + 2,
        log2_smallest_transform: block::SMALLEST_TRANSFORM_MINUS2.read(sizes) + 2,
        depth_inter: block::DEPTH_INTER.read(sizes),
        depth_intra: block::DEPTH_INTRA.read(sizes),
        has_asymmetric_partitions: can(feature::AMP),
        has_sao: can(feature::SAO),
        has_temporal_vectors: can(feature::TEMPORAL_MVP),
        has_strong_smoothing: must(feature::STRONG_INTRA_SMOOTHING),
        hides_signs: can(feature::SIGN_DATA_HIDING),
        is_intra_constrained: must(feature::CONSTRAINED_INTRA_PRED),
        skips_transforms: must(feature::TRANSFORM_SKIP),
        has_qp_deltas: can(feature::CU_QP_DELTA),
    };
    if !tools.are_consistent() {
        return Err(refused("the driver tells sizes of blocks that HEVC does not have"));
    }
    Ok(tools)
}

impl StreamCodec for Hevc {
    const CODEC: Codec = Codec::Hevc;

    fn new(config: &EncoderConfig, ability: &dyn Fn(VAConfigAttribType) -> Option<u32>) -> Result<Self> {
        const USED_HEADERS: u32 =
            VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_PICTURE | VA_ENC_PACKED_HEADER_SLICE;
        let headers = ability(VAConfigAttribEncPackedHeaders).unwrap_or(0) & USED_HEADERS;
        if headers & VA_ENC_PACKED_HEADER_SLICE == 0 {
            return Err(refused("the encoder for HEVC takes no headers of slices"));
        }
        let features = ability(VAConfigAttribEncHEVCFeatures);
        let sizes = ability(VAConfigAttribEncHEVCBlockSizes);
        let Some((features, sizes)) = features.zip(sizes) else {
            return Err(refused("the driver does not tell what its encoder for HEVC does"));
        };
        let tools = tools(features, sizes)?;
        let directions = ability(VAConfigAttribPredictionDirection).unwrap_or(0);
        let alignment = (1_u32 << tools.log2_smallest_coding).max(SMALLEST_ALIGNMENT);
        Ok(Self {
            stream: Stream::new(
                config,
                tools,
                alignment,
                directions & VA_PREDICTION_DIRECTION_BI_NOT_EMPTY != 0,
            ),
            keyframe_interval: config.keyframe_interval,
            headers,
        })
    }

    fn coded_size(&self) -> (u32, u32) {
        self.stream.coded_size
    }

    fn own_headers(&self) -> u32 {
        self.headers
    }

    fn describe(&self, picture: &Planned, places: &Places, commands: &mut Commands<'_>) -> Result<()> {
        let kind = self.stream.kind(picture);
        commands.add(VAEncSequenceParameterBufferType, &self.sequence())?;
        if picture.is_key() {
            // only for the driver, which learns more from them than from its own structures; containers have them already
            let [video, sequence, set] = self.stream.sets(picture.look);
            if self.headers & VA_ENC_PACKED_HEADER_SEQUENCE != 0 {
                let both = [with_start_code(&video), with_start_code(&sequence)].concat();
                commands.add_header(VAEncPackedHeaderSequence, &both, both.len() * 8)?;
            }
            if self.headers & VA_ENC_PACKED_HEADER_PICTURE != 0 {
                let set = with_start_code(&set);
                commands.add_header(VAEncPackedHeaderPicture, &set, set.len() * 8)?;
            }
        }
        commands.add(VAEncPictureParameterBufferType, &self.picture(picture, places))?;
        let header = with_start_code(&self.stream.slice_header(kind, picture));
        commands.add_header(VAEncPackedHeaderSlice, &header, header.len() * 8)?;
        commands.add(VAEncSliceParameterBufferType, &self.slice(kind, picture, places))
    }

    fn codec_config(&self, look: Look) -> Vec<u8> {
        self.stream.record(look)
    }

    fn packet(&self, stream: &[u8]) -> Result<Vec<u8>> {
        packets::hevc(stream)
    }
}

impl Hevc {
    fn sequence(&self) -> VAEncSequenceParameterBufferHEVC {
        let Stream {
            tools,
            coded_size: (width, height),
            ..
        } = self.stream;
        let mut sequence = VAEncSequenceParameterBufferHEVC::zeroed();
        sequence.general_profile_idc = self.stream.profile();
        sequence.general_level_idc = self.stream.level;
        sequence.intra_period = self.keyframe_interval;
        sequence.intra_idr_period = self.keyframe_interval;
        sequence.ip_period = 1;
        sequence.pic_width_in_luma_samples = width as u16;
        sequence.pic_height_in_luma_samples = height as u16;
        let more_bits = u32::from(self.stream.bit_depth) - 8;
        sequence.seq_fields = seq::CHROMA_FORMAT_IDC.of(headers::CHROMA_420)
            | seq::BIT_DEPTH_LUMA_MINUS8.of(more_bits)
            | seq::BIT_DEPTH_CHROMA_MINUS8.of(more_bits)
            | seq::STRONG_INTRA_SMOOTHING_ENABLED_FLAG.of(tools.has_strong_smoothing)
            | seq::AMP_ENABLED_FLAG.of(tools.has_asymmetric_partitions)
            | seq::SAMPLE_ADAPTIVE_OFFSET_ENABLED_FLAG.of(tools.has_sao)
            | seq::SPS_TEMPORAL_MVP_ENABLED_FLAG.of(tools.has_temporal_vectors)
            | seq::LOW_DELAY_SEQ.of(true);
        sequence.log2_min_luma_coding_block_size_minus3 = (tools.log2_smallest_coding - 3) as u8;
        sequence.log2_diff_max_min_luma_coding_block_size = (tools.log2_tree - tools.log2_smallest_coding) as u8;
        sequence.log2_min_transform_block_size_minus2 = (tools.log2_smallest_transform - 2) as u8;
        sequence.log2_diff_max_min_transform_block_size =
            (tools.log2_largest_transform - tools.log2_smallest_transform) as u8;
        sequence.max_transform_hierarchy_depth_inter = tools.depth_inter as u8;
        sequence.max_transform_hierarchy_depth_intra = tools.depth_intra as u8;
        sequence
    }

    fn picture(&self, picture: &Planned, places: &Places) -> VAEncPictureParameterBufferHEVC {
        let tools = &self.stream.tools;
        let is_key = picture.is_key();
        let mut parameters = VAEncPictureParameterBufferHEVC::zeroed();
        parameters.decoded_curr_pic = VAPictureHEVC {
            picture_id: places.reconstructed,
            pic_order_cnt: picture.since_key as i32,
            ..VAPictureHEVC::zeroed()
        };
        parameters.reference_frames = references(picture, places);
        parameters.coded_buf = places.coded;
        parameters.collocated_ref_pic_index = if is_key || !tools.has_temporal_vectors {
            NOT_COLLOCATED
        } else {
            0
        };
        parameters.pic_init_qp = NEUTRAL_QP;
        parameters.nal_unit_type = if is_key { UNIT_KEY } else { UNIT_TRAILING };
        parameters.pic_fields = pic::IDR_PIC_FLAG.of(is_key)
            | pic::CODING_TYPE.of(if is_key { CODING_TYPE_I } else { CODING_TYPE_P })
            | pic::REFERENCE_PIC_FLAG.of(true)
            | pic::SIGN_DATA_HIDING_ENABLED_FLAG.of(tools.hides_signs)
            | pic::CONSTRAINED_INTRA_PRED_FLAG.of(tools.is_intra_constrained)
            | pic::TRANSFORM_SKIP_ENABLED_FLAG.of(tools.skips_transforms)
            | pic::CU_QP_DELTA_ENABLED_FLAG.of(tools.has_qp_deltas);
        parameters
    }

    fn slice(&self, kind: SliceKind, picture: &Planned, places: &Places) -> VAEncSliceParameterBufferHEVC {
        let tools = &self.stream.tools;
        let mut slice = VAEncSliceParameterBufferHEVC::zeroed();
        slice.num_ctu_in_slice = self.stream.trees();
        slice.slice_type = kind as u8;
        slice.ref_pic_list0 = references(picture, places);
        slice.ref_pic_list1 = if kind == SliceKind::Bidirectional {
            slice.ref_pic_list0
        } else {
            [unused_entry(); 15]
        };
        slice.max_num_merge_cand = MERGE_CANDIDATES;
        slice.slice_qp_delta = picture.qp as i8 - NEUTRAL_QP as i8;
        let has_vectors = tools.has_temporal_vectors && !picture.is_key();
        slice.slice_fields = slice_fields::LAST_SLICE_OF_PIC_FLAG.of(true)
            | slice_fields::SLICE_TEMPORAL_MVP_ENABLED_FLAG.of(has_vectors)
            | slice_fields::SLICE_SAO_LUMA_FLAG.of(tools.has_sao)
            | slice_fields::SLICE_SAO_CHROMA_FLAG.of(tools.has_sao)
            | slice_fields::COLLOCATED_FROM_L0_FLAG.of(has_vectors);
        slice
    }
}

fn unused_entry() -> VAPictureHEVC {
    VAPictureHEVC {
        picture_id: VA_INVALID_SURFACE,
        flags: VA_PICTURE_HEVC_INVALID,
        ..VAPictureHEVC::zeroed()
    }
}

/// The picture before is the only one.
fn references(picture: &Planned, places: &Places) -> [VAPictureHEVC; 15] {
    let mut entries = [unused_entry(); 15];
    if let ([first, ..], Some(reference), Some(before)) =
        (&mut entries, places.reference, picture.since_key.checked_sub(1))
    {
        *first = VAPictureHEVC {
            picture_id: reference,
            pic_order_cnt: before as i32,
            flags: VA_PICTURE_HEVC_RPS_ST_CURR_BEFORE,
            ..VAPictureHEVC::zeroed()
        };
    }
    entries
}

#[cfg(test)]
mod tests;
