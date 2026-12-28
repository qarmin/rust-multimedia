//! Encoding of H.264: the parameter sets for containers and the structures of libva.
//!
//! The driver writes the headers of the slices from the same numbers as are in the parameter sets here, so both must agree.

use super::{Places, StreamCodec, write_colors};
use crate::{
    decoders::common::error::Result,
    encoders::common::{Codec, EncoderConfig, Look},
    hw::{
        decoder::refused,
        encoder::Planned,
        packets,
        plain::Plain,
        units::{BitWriter, unit},
        vaapi::{
            display::Commands,
            ffi::{
                VA_INVALID_ID, VA_INVALID_SURFACE, VA_PICTURE_H264_INVALID, VA_PICTURE_H264_SHORT_TERM_REFERENCE,
                VAConfigAttribType, VAEncPictureParameterBufferH264, VAEncPictureParameterBufferType,
                VAEncSequenceParameterBufferH264, VAEncSequenceParameterBufferType, VAEncSliceParameterBufferH264,
                VAEncSliceParameterBufferType, VAPictureH264, enc_picture_parameter_buffer_h264_pic_fields as pic,
                enc_sequence_parameter_buffer_h264_seq_fields as seq,
            },
        },
    },
};

const MACROBLOCK: u32 = 16;
const PROFILE_BASELINE: u8 = 66;
const PROFILE_HIGH: u8 = 100;
const CONSTRAINT_SETS_0_AND_1: u8 = 0b1100_0000;
const CHROMA_420: u32 = 1;
const FRAME_NUM_BITS: u32 = 8;
/// Pictures are shown in the order of decoding, and nothing about it is told in the slices.
const ORDER_OF_DECODING: u32 = 2;
const MOST_REFERENCES: u32 = 1;
const NEUTRAL_QP: u8 = 26;
/// Offsets of the edges of the picture count pairs of samples.
const CROP_UNIT: u32 = 2;

/// Header of a unit that others refer to.
const REFERENCE_IDC: u8 = 3 << 5;
const UNIT_SEQUENCE_SET: u8 = 7;
const UNIT_PICTURE_SET: u8 = 8;

const SLICE_P: u8 = 0;
const SLICE_I: u8 = 2;

/// `level_idc`, macroblocks a second and macroblocks of a picture (table A-1).
const LEVELS: [(u8, u64, u64); 12] = [
    (30, 40_500, 1_620),
    (31, 108_000, 3_600),
    (32, 216_000, 5_120),
    (40, 245_760, 8_192),
    (42, 522_240, 8_704),
    (50, 589_824, 22_080),
    (51, 983_040, 36_864),
    (52, 2_073_600, 36_864),
    (60, 4_177_920, 139_264),
    (61, 8_355_840, 139_264),
    (62, 16_711_680, 139_264),
    (62, u64::MAX, u64::MAX),
];

pub(super) struct H264 {
    width: u32,
    height: u32,
    /// In macroblocks.
    columns: u16,
    rows: u16,
    level: u8,
    /// Without CABAC and transforms of 8x8 samples.
    is_baseline: bool,
    keyframe_interval: u32,
}

fn level_of(macroblocks: u64, config: &EncoderConfig) -> u8 {
    let duration = config.frame_duration;
    let a_second = (macroblocks * u64::from(duration.denominator)).div_ceil(u64::from(duration.numerator.max(1)));
    let fits = |&&(_, speed, size): &&(u8, u64, u64)| a_second <= speed && macroblocks <= size;
    LEVELS.iter().find(fits).map_or(u8::MAX, |&(level, ..)| level)
}

impl StreamCodec for H264 {
    const CODEC: Codec = Codec::H264;

    fn new(config: &EncoderConfig, _ability: &dyn Fn(VAConfigAttribType) -> Option<u32>) -> Result<Self> {
        let blocks = |side: u32| u16::try_from(side.div_ceil(MACROBLOCK)).map_err(|_| refused("pictures too large"));
        let (columns, rows) = (blocks(config.width)?, blocks(config.height)?);
        Ok(Self {
            width: config.width,
            height: config.height,
            columns,
            rows,
            level: level_of(u64::from(columns) * u64::from(rows), config),
            is_baseline: config.for_old_players,
            keyframe_interval: config.keyframe_interval,
        })
    }

    fn coded_size(&self) -> (u32, u32) {
        (u32::from(self.columns) * MACROBLOCK, u32::from(self.rows) * MACROBLOCK)
    }

    fn own_headers(&self) -> u32 {
        0
    }

    fn describe(&self, picture: &Planned, places: &Places, commands: &mut Commands<'_>) -> Result<()> {
        commands.add(VAEncSequenceParameterBufferType, &self.sequence())?;
        commands.add(VAEncPictureParameterBufferType, &self.picture(picture, places))?;
        commands.add(VAEncSliceParameterBufferType, &self.slice(picture, places))
    }

    fn codec_config(&self, look: Look) -> Vec<u8> {
        let [profile, constraints] = self.profile();
        packets::avc_record(
            [profile, constraints, self.level],
            &self.sequence_set(look),
            &self.picture_set(),
        )
    }

    fn packet(&self, stream: &[u8]) -> Result<Vec<u8>> {
        packets::h264(stream)
    }
}

impl H264 {
    const fn profile(&self) -> [u8; 2] {
        if self.is_baseline {
            [PROFILE_BASELINE, CONSTRAINT_SETS_0_AND_1]
        } else {
            [PROFILE_HIGH, 0]
        }
    }

    /// Samples of the last macroblocks that are not shown, on the right and at the bottom.
    fn cropped(&self) -> [u32; 2] {
        let (width, height) = self.coded_size();
        [width - self.width, height - self.height]
    }

    /// `seq_parameter_set_rbsp()`, 7.3.2.1.1.
    fn sequence_set(&self, look: Look) -> Vec<u8> {
        let [profile, constraints] = self.profile();
        let mut bits = BitWriter::default();
        bits.put(profile, 8);
        bits.put(constraints, 8);
        bits.put(self.level, 8);
        bits.ue(0);
        if !self.is_baseline {
            bits.ue(CHROMA_420);
            // 8 bits in luma and chroma, no lossless blocks, no matrices
            bits.ue(0);
            bits.ue(0);
            bits.flag(false);
            bits.flag(false);
        }
        bits.ue(FRAME_NUM_BITS - 4);
        bits.ue(ORDER_OF_DECODING);
        bits.ue(MOST_REFERENCES);
        // gaps in the numbers of frames
        bits.flag(false);
        bits.ue(u32::from(self.columns) - 1);
        bits.ue(u32::from(self.rows) - 1);
        // only frames, and vectors of direct prediction for 8x8 samples
        bits.flag(true);
        bits.flag(true);
        let [right, bottom] = self.cropped();
        let is_cropped = right > 0 || bottom > 0;
        bits.flag(is_cropped);
        if is_cropped {
            bits.ue(0);
            bits.ue(right / CROP_UNIT);
            bits.ue(0);
            bits.ue(bottom / CROP_UNIT);
        }
        bits.flag(true);
        // aspect ratio and overscan
        bits.put(0_u32, 2);
        write_colors(&mut bits, look);
        // place of chroma, timing, both models of the buffer, structure of pictures, limits
        bits.put(0_u32, 6);
        unit(&[REFERENCE_IDC | UNIT_SEQUENCE_SET], &bits.finish())
    }

    /// `pic_parameter_set_rbsp()`, 7.3.2.2.
    fn picture_set(&self) -> Vec<u8> {
        let mut bits = BitWriter::default();
        bits.ue(0);
        bits.ue(0);
        bits.flag(!self.is_baseline);
        // no order in the slices, one group of slices, one reference in both lists, no weights
        bits.flag(false);
        bits.ue(0);
        bits.ue(0);
        bits.ue(0);
        bits.put(0_u32, 3);
        // both quantisers begin with 26, chroma has no offset
        bits.se(0);
        bits.se(0);
        bits.se(0);
        // slices tell about the filter; intra prediction and repeated slices are as usual
        bits.flag(true);
        bits.put(0_u32, 2);
        if !self.is_baseline {
            bits.flag(true);
            bits.flag(false);
            bits.se(0);
        }
        unit(&[REFERENCE_IDC | UNIT_PICTURE_SET], &bits.finish())
    }

    fn sequence(&self) -> VAEncSequenceParameterBufferH264 {
        let mut sequence = VAEncSequenceParameterBufferH264::zeroed();
        sequence.level_idc = self.level;
        sequence.intra_period = self.keyframe_interval;
        sequence.intra_idr_period = self.keyframe_interval;
        sequence.ip_period = 1;
        sequence.max_num_ref_frames = MOST_REFERENCES;
        sequence.picture_width_in_mbs = self.columns;
        sequence.picture_height_in_mbs = self.rows;
        sequence.seq_fields = seq::CHROMA_FORMAT_IDC.of(CHROMA_420)
            | seq::FRAME_MBS_ONLY_FLAG.of(true)
            | seq::DIRECT_8X8_INFERENCE_FLAG.of(true)
            | seq::LOG2_MAX_FRAME_NUM_MINUS4.of(FRAME_NUM_BITS - 4)
            | seq::PIC_ORDER_CNT_TYPE.of(ORDER_OF_DECODING);
        let [right, bottom] = self.cropped();
        if right > 0 || bottom > 0 {
            sequence.frame_cropping_flag = 1;
            sequence.frame_crop_right_offset = right / CROP_UNIT;
            sequence.frame_crop_bottom_offset = bottom / CROP_UNIT;
        }
        sequence
    }

    fn picture(&self, picture: &Planned, places: &Places) -> VAEncPictureParameterBufferH264 {
        let mut parameters = VAEncPictureParameterBufferH264::zeroed();
        parameters.CurrPic = entry(places.reconstructed, picture.since_key, 0);
        parameters.ReferenceFrames = [unused_entry(); 16];
        if let ([first, ..], Some(reference)) = (&mut parameters.ReferenceFrames, reference_entry(picture, places)) {
            *first = reference;
        }
        parameters.coded_buf = places.coded;
        parameters.frame_num = frame_num(picture.since_key) as u16;
        parameters.pic_init_qp = NEUTRAL_QP;
        parameters.pic_fields = pic::IDR_PIC_FLAG.of(picture.is_key())
            | pic::REFERENCE_PIC_FLAG.of(1_u32)
            | pic::ENTROPY_CODING_MODE_FLAG.of(!self.is_baseline)
            | pic::TRANSFORM_8X8_MODE_FLAG.of(!self.is_baseline)
            | pic::DEBLOCKING_FILTER_CONTROL_PRESENT_FLAG.of(true);
        parameters
    }

    fn slice(&self, picture: &Planned, places: &Places) -> VAEncSliceParameterBufferH264 {
        let mut slice = VAEncSliceParameterBufferH264::zeroed();
        slice.num_macroblocks = u32::from(self.columns) * u32::from(self.rows);
        slice.macroblock_info = VA_INVALID_ID;
        slice.slice_type = if picture.is_key() { SLICE_I } else { SLICE_P };
        // two key pictures in a row have to have different ones
        slice.idr_pic_id = picture.keys_before as u16;
        slice.num_ref_idx_active_override_flag = u8::from(!picture.is_key());
        slice.RefPicList0 = [unused_entry(); 32];
        slice.RefPicList1 = [unused_entry(); 32];
        if let ([first, ..], Some(reference)) = (&mut slice.RefPicList0, reference_entry(picture, places)) {
            *first = reference;
        }
        slice.slice_qp_delta = picture.qp as i8 - NEUTRAL_QP as i8;
        slice
    }
}

const fn frame_num(since_key: u32) -> u32 {
    since_key % (1 << FRAME_NUM_BITS)
}

fn entry(surface: u32, since_key: u32, flags: u32) -> VAPictureH264 {
    // pictures count as two fields
    let order = since_key as i32 * 2;
    VAPictureH264 {
        picture_id: surface,
        frame_idx: frame_num(since_key),
        flags,
        TopFieldOrderCnt: order,
        BottomFieldOrderCnt: order,
        ..VAPictureH264::zeroed()
    }
}

fn unused_entry() -> VAPictureH264 {
    VAPictureH264 {
        picture_id: VA_INVALID_SURFACE,
        flags: VA_PICTURE_H264_INVALID,
        ..VAPictureH264::zeroed()
    }
}

fn reference_entry(picture: &Planned, places: &Places) -> Option<VAPictureH264> {
    let before = picture.since_key.checked_sub(1)?;
    Some(entry(places.reference?, before, VA_PICTURE_H264_SHORT_TERM_REFERENCE))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::common::FrameDuration;

    fn codec(change: impl FnOnce(&mut EncoderConfig)) -> H264 {
        let mut config = EncoderConfig::new(1920, 1080, 25);
        change(&mut config);
        H264::new(&config, &|_| None).unwrap()
    }

    fn planned(since_key: u32) -> Planned {
        Planned {
            number: 300 + u64::from(since_key),
            since_key,
            keys_before: 3,
            qp: 30,
            look: Look::default(),
        }
    }

    #[test]
    fn levels_follow_size_and_speed() {
        assert_eq!(codec(|_| ()).level, 40);
        assert_eq!(
            codec(|config| config.frame_duration = FrameDuration::new(1, 60)).level,
            42
        );
        let large = |config: &mut EncoderConfig| (config.width, config.height) = (3840, 2160);
        assert_eq!(codec(large).level, 51);
        assert_eq!(codec(|config| (config.width, config.height) = (640, 480)).level, 30);
    }

    #[test]
    fn our_own_decoder_reads_the_parameter_sets() {
        for for_old_players in [false, true] {
            let codec = codec(|config| config.for_old_players = for_old_players);
            let record = codec.codec_config(Look::of_colors(false, [1; 3]));
            let set = codec.sequence_set(Look::of_colors(false, [1; 3]));
            assert_eq!(record[1..4], set[1..4]);
            crate::decoders::h264::H264Planner::new(&record, crate::decoders::common::limits::Limits::default())
                .unwrap();
        }
    }

    #[test]
    fn numbers_of_frames_wrap() {
        let places = Places {
            reconstructed: 7,
            reference: Some(6),
            coded: 9,
        };
        let codec = codec(|_| ());
        let picture = codec.picture(&planned(256), &places);
        assert_eq!((picture.frame_num, picture.ReferenceFrames[0].frame_idx), (0, 255));
        assert_eq!(picture.CurrPic.TopFieldOrderCnt, 512);
        assert_eq!(
            (picture.CurrPic.picture_id, picture.ReferenceFrames[0].picture_id),
            (7, 6)
        );
        assert_eq!(picture.ReferenceFrames[1].picture_id, VA_INVALID_SURFACE);
        let slice = codec.slice(&planned(1), &places);
        assert_eq!(
            (slice.slice_type, slice.slice_qp_delta, slice.idr_pic_id),
            (SLICE_P, 4, 3)
        );
        assert_eq!(slice.num_macroblocks, 120 * 68);
    }
}
