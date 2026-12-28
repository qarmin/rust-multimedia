//! Pictures as the parsers would plan them, for tests of the structures that the drivers get.

pub(crate) mod h264 {
    use crate::decoders::{
        common::media::Chroma,
        h264::{ListEntry, PictureFacts, PictureJob, SequenceFacts, SliceJob, SliceType, SliceWeights, StoredFrame},
    };

    fn stored(surface: u32) -> StoredFrame {
        StoredFrame {
            surface,
            is_long: false,
            index: 2,
            fields: [true; 2],
            orders: [4, 5],
        }
    }

    pub(crate) fn slice() -> SliceJob {
        SliceJob {
            unit: vec![0x41, 1, 2, 3],
            data_position: 30,
            first_macroblock: 0,
            kind: SliceType::P,
            direct_spatial: false,
            cabac_init: 2,
            quantiser_change: -3,
            filter: 2,
            filter_offsets: [1, -2],
            lists: [
                vec![ListEntry {
                    frame: stored(7),
                    field: None,
                }],
                Vec::new(),
            ],
            weights: Some(SliceWeights {
                shifts: [5, 6],
                lists: [vec![[(33, -4), (65, 1), (66, 2)]], Vec::new()],
            }),
        }
    }

    pub(crate) fn job() -> PictureJob {
        PictureJob {
            surface: 8,
            sequence: SequenceFacts {
                profile: 100,
                constraints: 0,
                level: 40,
                width: 120,
                height: 68,
                chroma: Chroma::Yuv420,
                separate_planes: false,
                bit_depth: 8,
                bypasses_transform: false,
                frame_num_bits: 4,
                order_kind: 0,
                order_bits: 6,
                order_lacks_deltas: false,
                reference_frames: 3,
                buffer_frames: 4,
                allows_gaps: false,
                frames_only: true,
                adaptive_fields: false,
                direct_8x8: true,
            },
            picture: PictureFacts {
                uses_cabac: true,
                has_bottom_order: false,
                has_slice_groups: false,
                references: [3, 1],
                weights_predicted: true,
                bidirectional_weights: 2,
                quantisers: [-3, 0],
                chroma_offsets: [-2, -1],
                controls_filter: true,
                constrained_intra: false,
                has_redundant_slices: false,
                transform_8x8: true,
                scaling_4x4: [[16; 16]; 6],
                scaling_8x8: [[16; 64]; 2],
            },
            field: None,
            is_second_field: false,
            deviates_like_x264: false,
            is_idr: false,
            is_reference: true,
            frame_num: 3,
            orders: [6, 7],
            references: vec![stored(7)],
            slices: vec![slice()],
        }
    }
}

pub(crate) mod hevc {
    use crate::decoders::{
        common::media::Chroma,
        hevc::{PictureFacts, PictureJob, SegmentJob, SequenceFacts, SliceKind, SliceWeights, StoredFrame},
    };

    pub(crate) fn segment() -> SegmentJob {
        SegmentJob {
            unit: vec![2, 1, 9, 9],
            data_position: 9,
            header_preventions: 1,
            entry_points: 2,
            address: 17,
            is_dependent: false,
            kind: SliceKind::Bidirectional,
            has_temporal_motion: true,
            sample_offsets: [true, false],
            lists: [vec![1, 0], vec![0]],
            has_zero_second_difference: false,
            uses_other_contexts: true,
            collocated: Some((1, 0)),
            weights: Some(SliceWeights {
                shifts: [6, 5],
                lists: [
                    vec![[(64, 0), (32, 0), (32, 0)], [(60, -7), (33, 4), (31, -5)]],
                    vec![[(64, 0), (32, 0), (32, 0)]],
                ],
            }),
            merge_candidates: 3,
            quantiser_change: -4,
            chroma_qp_offsets: [1, -1],
            is_deblocking_disabled: false,
            deblocking_offsets: [2, -3],
            filters_across: true,
        }
    }

    pub(crate) fn job() -> PictureJob {
        let stored = |surface, order| StoredFrame {
            surface,
            order,
            is_long_term: false,
        };
        PictureJob {
            surface: 3,
            order: 12,
            sequence: SequenceFacts {
                width: 1920,
                height: 1080,
                chroma: Chroma::Yuv420,
                bit_depths: [10; 2],
                is_extended: false,
                log2_order_modulus: 8,
                stored_pictures: 5,
                reordered_pictures: 2,
                log2_smallest_coding: 3,
                log2_tree_block: 6,
                log2_smallest_transform: 2,
                log2_largest_transform: 5,
                transform_depth_inter: 1,
                transform_depth_intra: 2,
                has_scaling: false,
                has_asymmetric_partitions: true,
                has_sample_offsets: true,
                pcm: None,
                reference_sets: 4,
                long_term_candidates: None,
                has_temporal_motion: true,
                has_strong_smoothing: true,
            },
            picture: PictureFacts {
                has_dependent_segments: false,
                has_output_flag: false,
                extra_slice_bits: 0,
                hides_signs: true,
                has_context_choice: true,
                default_references: [3, 1],
                initial_qp: 20,
                is_intra_constrained: false,
                skips_transforms: false,
                qp_depth: Some(2),
                chroma_qp_offsets: [6, -6],
                has_slice_chroma_offsets: true,
                weights_forward: false,
                weights_both: true,
                has_lossless_blocks: false,
                tiles: [vec![15, 15], vec![17]],
                filters_across_tiles: false,
                has_wavefronts: false,
                filters_across_slices: true,
                overrides_deblocking: false,
                is_deblocking_disabled: false,
                deblocking_offsets: [-1, 1],
                modifies_lists: false,
                log2_parallel_merge: 2,
                has_header_extension: false,
            },
            scaling: None,
            is_random_access: false,
            is_idr: false,
            reference_bits: 11,
            reference_source_count: 0,
            references: vec![stored(1, 16), stored(2, 8)],
            before: vec![1],
            after: vec![0],
            long_term: Vec::new(),
            segments: vec![segment()],
        }
    }
}

pub(crate) mod vp9 {
    use crate::decoders::{
        common::media::Chroma,
        vp9::{CodedFacts, FrameJob, FrameType, SegmentFacts},
    };

    pub(crate) fn job() -> FrameJob {
        let segment = SegmentFacts {
            reference: None,
            skips: false,
            levels: [[12, 12], [11, 11], [10, 10], [10, 10]],
            quantizers: [[50, 60], [52, 64]],
        };
        let mut segments = [segment; 8];
        segments[2] = SegmentFacts {
            reference: Some(3),
            skips: true,
            ..segment
        };
        FrameJob {
            surface: 9,
            data: vec![0x82, 0, 1, 2, 3, 4],
            header_size: 2,
            compressed_size: 3,
            width: 1920,
            height: 1080,
            chroma: Chroma::Yuv420,
            bit_depth: 8,
            profile: 0,
            kind: FrameType::Inter,
            is_shown: true,
            is_resilient: false,
            uses_previous_motion: true,
            reset: 0,
            stored: [Some(1), Some(2), None, Some(4), None, None, None, None],
            references: [0, 1, 3],
            sign_bias: [false, false, true],
            high_precision: true,
            interpolation: None,
            saves_context: true,
            adapts_context: true,
            context: 1,
            is_lossless: false,
            filter_level: 12,
            filter_sharpness: 0,
            tile_columns_log2: 2,
            tile_rows_log2: 0,
            is_segmented: false,
            map: None,
            segments,
            coded: CodedFacts {
                filter_deltas: None,
                quantizer: 40,
                quantizer_deltas: [0; 3],
                is_absolute: false,
                features: [[None; 4]; 8],
            },
        }
    }
}

pub(crate) mod av1 {
    use std::sync::Arc;

    use crate::decoders::{
        av1::{Av1Planner, FrameHeader, FrameJob, FrameSyntax},
        common::{
            accelerated::{PicturePlanner, Step},
            limits::Limits,
            media::Packet,
        },
    };

    /// A sequence of 64x48 with nothing but a picture of 8 bits, and a key frame whose tile is not decoded here.
    pub(crate) fn job() -> FrameJob {
        // written bit by bit after sections 5.5 and 5.9 of the specification
        let sequence = [
            ("profile, still picture, reduced header", 0b00011, 5),
            ("level", 0, 5),
            ("lengths of the sizes, minus 1", 0b01010101, 8),
            ("width minus 1", 63, 6),
            ("height minus 1", 47, 6),
            ("128 samples, filter intra, intra edges", 0b011, 3),
            ("super resolution, cdef, restoration", 0b010, 3),
            ("high depth, monochrome, color description, range", 0b0000, 4),
            ("position of chroma", 0, 2),
            ("separate deltas, film grain", 0b00, 2),
            ("end", 1, 1),
        ];
        let frame = [
            ("probabilities stay, screen content", 0b00, 2),
            ("render size", 0, 1),
            ("uniform tiles", 1, 1),
            ("base quantizer", 100, 8),
            ("delta of luma, of chroma, matrices", 0b0000, 4),
            ("segments", 0, 1),
            ("quantizers in blocks", 0, 1),
            ("levels of luma", 0b000101000110, 12),
            ("levels of chroma", 0b000001000010, 12),
            ("sharpness, deltas", 0b0100, 4),
            ("damping, count, strengths of cdef", 0b0100000100001000, 16),
            ("largest transforms", 0, 1),
            ("reduced transforms", 0, 1),
        ];
        let mut data = unit(1, &pack(&sequence));
        data.extend(unit(6, &[pack(&frame), vec![1, 2, 3]].concat()));
        let packet = Packet {
            track: 0,
            offset: 0,
            pts: None,
            dts: None,
            key: true,
            new_config: None,
            data: data.into(),
        };
        let mut planner = Av1Planner::new(&[], Limits::default());
        planner.send(&packet).unwrap();
        match planner.next_step() {
            Some(Step::Decode(job)) => job,
            _ => panic!("nothing to decode"),
        }
    }

    fn unit(kind: u8, payload: &[u8]) -> Vec<u8> {
        let mut unit = vec![kind << 3 | 2, payload.len() as u8];
        unit.extend_from_slice(payload);
        unit
    }

    fn pack(fields: &[(&str, u32, u32)]) -> Vec<u8> {
        let bits: Vec<_> = fields
            .iter()
            .flat_map(|&(_, value, count)| (0..count).rev().map(move |place| (value >> place & 1) as u8))
            .collect();
        bits.chunks(8)
            .map(|chunk| chunk.iter().fold(0, |byte, bit| byte << 1 | bit) << (8 - chunk.len()))
            .collect()
    }

    pub(crate) fn change(job: &mut FrameJob, change: impl FnOnce(&mut FrameSyntax)) {
        let mut header = job.header.rav1d.clone();
        change(&mut header);
        job.header = Arc::new(FrameHeader::from_rav1d(header));
    }
}
