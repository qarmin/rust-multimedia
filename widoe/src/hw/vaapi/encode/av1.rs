//! Encoding of AV1: with a fixed quantiser the driver takes the headers of sequence and frame as they are and adds a tile
//! group, so everything they say is decided here, the strengths of the filters too.
//!
//! Every frame is stored in all eight slots, so that the frame before is the only reference.

mod headers;

use self::headers::{Filters, ORDER_BITS, Stream};
use super::{Places, StreamCodec};
use crate::{
    decoders::common::error::Result,
    encoders::common::{Codec, EncoderConfig, Look},
    hw::{
        decoder::refused,
        encoder::Planned,
        packets,
        plain::{Bits, Plain},
        vaapi::{
            display::Commands,
            ffi::{
                VA_ENC_PACKED_HEADER_PICTURE, VA_ENC_PACKED_HEADER_SEQUENCE, VA_FEATURE_REQUIRED, VA_INVALID_SURFACE,
                VAConfigAttribEncAV1, VAConfigAttribEncAV1Ext1, VAConfigAttribEncAV1Ext2,
                VAConfigAttribEncPackedHeaders, VAConfigAttribType, VAEncPackedHeaderPicture,
                VAEncPackedHeaderSequence, VAEncPictureParameterBufferAV1, VAEncPictureParameterBufferType,
                VAEncSequenceParameterBufferAV1, VAEncSequenceParameterBufferType, VAEncSliceParameterBufferType,
                VAEncTileGroupBufferAV1, enc_picture_parameter_buffer_av1_mode_control_flags as mode,
                enc_picture_parameter_buffer_av1_picture_flags as flags,
                enc_picture_parameter_buffer_av1_ref_frame_ctrl_l0 as search,
                enc_picture_parameter_buffer_av1_tile_group_obu_hdr_info as group,
                enc_sequence_parameter_buffer_av1_seq_fields as seq,
            },
        },
    },
};

/// Surfaces are made of whole blocks of this size.
const ALIGNMENT: u32 = 16;
/// Wider pictures need several tiles.
const MOST_COLUMNS: u32 = 4096;
/// Of the levels up to 5.3, which is less than a tile may have.
const MOST_SAMPLES: u32 = 8_912_896;
/// The numbers of tools in the value of `VAConfigAttribEncAV1`, two bits each.
const TOOLS: u32 = 14;
/// `VAConfigAttribValEncAV1Ext1::interpolation_filter`, bit of filters that are chosen for each block.
const SWITCHABLE_FILTERS: u32 = 1 << 4;
/// `VAConfigAttribValEncAV1Ext2::tx_mode_support`, and its bit of transforms that are chosen for each block.
const TRANSFORM_MODES: Bits = Bits::new(4, 3);
const SELECTED_TRANSFORMS: u32 = 1 << 2;
const TX_MODE_LARGEST: u32 = 1;
const TX_MODE_SELECT: u32 = 2;
const FILTER_EIGHT_TAPS: u8 = 0;
const FILTER_SWITCHABLE: u8 = 4;
const ALL_SLOTS: u8 = 0xFF;
/// The reference called `LAST_FRAME`, which all others are the same as.
const LAST_FRAME: u32 = 1;

pub(super) struct Av1 {
    stream: Stream,
    keyframe_interval: u32,
}

impl StreamCodec for Av1 {
    const CODEC: Codec = Codec::Av1;

    fn new(config: &EncoderConfig, ability: &dyn Fn(VAConfigAttribType) -> Option<u32>) -> Result<Self> {
        const NEEDED: u32 = VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_PICTURE;
        if ability(VAConfigAttribEncPackedHeaders).unwrap_or(0) & NEEDED != NEEDED {
            return Err(refused("the encoder for AV1 takes no headers"));
        }
        let tools = ability(VAConfigAttribEncAV1).unwrap_or(0);
        let is_needed = |tool: u32| Bits::new(tool * 2, 2).read(tools) == VA_FEATURE_REQUIRED;
        if (0..TOOLS).any(is_needed) {
            return Err(refused("the encoder for AV1 asks for tools that are not used here"));
        }
        if config.width > MOST_COLUMNS || config.width * config.height > MOST_SAMPLES {
            return Err(refused("AV1 with several tiles"));
        }
        let filters = ability(VAConfigAttribEncAV1Ext1).unwrap_or(0);
        let modes = TRANSFORM_MODES.read(ability(VAConfigAttribEncAV1Ext2).unwrap_or(0));
        Ok(Self {
            stream: Stream::new(
                config,
                filters & SWITCHABLE_FILTERS != 0,
                modes & SELECTED_TRANSFORMS != 0,
            ),
            keyframe_interval: config.keyframe_interval,
        })
    }

    fn coded_size(&self) -> (u32, u32) {
        let (width, height) = self.stream.size;
        (width.next_multiple_of(ALIGNMENT), height.next_multiple_of(ALIGNMENT))
    }

    fn own_headers(&self) -> u32 {
        VA_ENC_PACKED_HEADER_SEQUENCE | VA_ENC_PACKED_HEADER_PICTURE
    }

    fn describe(&self, picture: &Planned, places: &Places, commands: &mut Commands<'_>) -> Result<()> {
        let quantizer = packets::av1_quantizer(picture.qp);
        let filters = Filters::of(quantizer, picture.is_key());
        commands.add(VAEncSequenceParameterBufferType, &self.sequence())?;
        if picture.is_key() {
            let header = self.stream.sequence_header(picture.look);
            commands.add_header(VAEncPackedHeaderSequence, &header, header.len() * 8)?;
        }
        commands.add(
            VAEncPictureParameterBufferType,
            &self.picture(picture, places, quantizer, filters),
        )?;
        let header = self.stream.frame_header(picture, quantizer, filters);
        commands.add_header(VAEncPackedHeaderPicture, &header, header.len() * 8)?;
        // the only group with the only tile
        commands.add(VAEncSliceParameterBufferType, &VAEncTileGroupBufferAV1::zeroed())
    }

    fn codec_config(&self, look: Look) -> Vec<u8> {
        self.stream.record(look)
    }

    fn packet(&self, stream: &[u8]) -> Result<Vec<u8>> {
        packets::av1(stream)
    }
}

impl Av1 {
    fn sequence(&self) -> VAEncSequenceParameterBufferAV1 {
        let mut sequence = VAEncSequenceParameterBufferAV1::zeroed();
        sequence.seq_level_idx = self.stream.level;
        sequence.intra_period = self.keyframe_interval;
        sequence.ip_period = 1;
        sequence.seq_fields = seq::ENABLE_ORDER_HINT.of(true)
            | seq::ENABLE_CDEF.of(true)
            | seq::SUBSAMPLING_X.of(true)
            | seq::SUBSAMPLING_Y.of(true);
        sequence.order_hint_bits_minus_1 = ORDER_BITS as u8 - 1;
        sequence
    }

    fn picture(
        &self,
        picture: &Planned,
        places: &Places,
        quantizer: u8,
        filters: Filters,
    ) -> VAEncPictureParameterBufferAV1 {
        let (width, height) = self.stream.size;
        let [columns, rows] = self.stream.superblocks();
        let is_inter = !picture.is_key();
        let mut parameters = VAEncPictureParameterBufferAV1::zeroed();
        parameters.frame_width_minus_1 = (width - 1) as u16;
        parameters.frame_height_minus_1 = (height - 1) as u16;
        parameters.reconstructed_frame = places.reconstructed;
        parameters.coded_buf = places.coded;
        parameters.reference_frames = [places.reference.unwrap_or(VA_INVALID_SURFACE); 8];
        parameters.primary_ref_frame = if is_inter { 0 } else { headers::NO_PRIMARY };
        parameters.order_hint = headers::order_hint(picture.since_key) as u8;
        parameters.refresh_frame_flags = ALL_SLOTS;
        if is_inter {
            parameters.ref_frame_ctrl_l0 = search::SEARCH_IDX0.of(LAST_FRAME);
        }
        // a key picture that is shown is decoded as if it were resilient
        parameters.picture_flags = flags::FRAME_TYPE.of(is_inter) | flags::ERROR_RESILIENT_MODE.of(!is_inter);
        parameters.filter_level = [filters.level; 2];
        parameters.filter_level_u = filters.level;
        parameters.filter_level_v = filters.level;
        parameters.interpolation_filter = if self.stream.switches_filters {
            FILTER_SWITCHABLE
        } else {
            FILTER_EIGHT_TAPS
        };
        parameters.base_qindex = quantizer;
        parameters.min_base_qindex = 1;
        parameters.max_base_qindex = u8::MAX;
        parameters.mode_control_flags = mode::TX_MODE.of(if self.stream.selects_transforms {
            TX_MODE_SELECT
        } else {
            TX_MODE_LARGEST
        });
        parameters.tile_cols = 1;
        parameters.tile_rows = 1;
        parameters.width_in_sbs_minus_1 = first_of_many(columns - 1);
        parameters.height_in_sbs_minus_1 = first_of_many(rows - 1);
        parameters.cdef_damping_minus_3 = filters.damping_minus_3;
        parameters.cdef_y_strengths = [filters.strength(); 8];
        parameters.cdef_uv_strengths = [filters.strength(); 8];
        parameters.tile_group_obu_hdr_info = group::OBU_HAS_SIZE_FIELD.of(true) as u8;
        parameters
    }
}

fn first_of_many(value: u32) -> [u16; 63] {
    std::array::from_fn(|index| if index == 0 { value as u16 } else { 0 })
}

#[cfg(test)]
mod tests;
