//! The structures of the specifications, with bit fields as numbers and all reserved fields left at zero. `dxva.h` packs them
//! to single bytes; where every field lies at a multiple of its size anyway, `repr(C)` says the same.

use crate::hw::plain::Plain;

/// # Safety
///
/// There must be no padding between or behind the fields.
pub(super) unsafe trait Packed: Plain {}

/// Whole pictures of a structure without padding have the size that its fields add up to.
macro_rules! packed {
    ($($name:ty = $size:literal;)*) => {
        $(
            const _: () = assert!(size_of::<$name>() == $size);

            // SAFETY: it consists of numbers.
            unsafe impl Plain for $name {}
            // SAFETY: the fields add up to the size checked above.
            unsafe impl Packed for $name {}
        )*
    };
}

packed! {
    ShortSlice = 10;
    H264Picture = 1040;
    H264Matrices = 224;
    HevcPicture = 232;
    HevcMatrices = 1000;
    Vp9Picture = 208;
    Vp9Segmentation = 83;
    Av1Picture = 912;
    Av1Reference = 36;
    Av1Tiles = 260;
    Av1Filters = 28;
    Av1Quantizers = 12;
    Av1Directions = 17;
    Av1Segmentation = 140;
    Av1Grain = 158;
    Av1Tile = 16;
}

/// `DXVA_Slice_H264_Short`, the same for HEVC and VP9.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(super) struct ShortSlice {
    pub(super) location: u32,
    pub(super) size: u32,
    pub(super) chopping: u16,
}

/// `DXVA_PicParams_H264`
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct H264Picture {
    pub(super) width_in_macroblocks_minus_1: u16,
    pub(super) height_in_macroblocks_minus_1: u16,
    pub(super) current: u8,
    pub(super) reference_frames: u8,
    pub(super) fields: u16,
    pub(super) bit_depth_luma_minus_8: u8,
    pub(super) bit_depth_chroma_minus_8: u8,
    /// `Reserved16Bits`
    pub(super) generation: u16,
    pub(super) report: u32,
    pub(super) references: [u8; 16],
    pub(super) current_orders: [i32; 2],
    pub(super) orders: [[i32; 2]; 16],
    pub(super) initial_qs_minus_26: i8,
    pub(super) chroma_offset: i8,
    pub(super) second_chroma_offset: i8,
    /// `ContinuationFlag`
    pub(super) is_complete: u8,
    pub(super) initial_qp_minus_26: i8,
    pub(super) default_references_minus_1: [u8; 2],
    pub(super) reserved_a: u8,
    pub(super) frame_numbers: [u16; 16],
    pub(super) used_fields: u32,
    pub(super) missing_frames: u16,
    pub(super) frame_number: u16,
    pub(super) log2_frame_numbers_minus_4: u8,
    pub(super) order_kind: u8,
    pub(super) log2_order_modulus_minus_4: u8,
    pub(super) order_lacks_deltas: u8,
    pub(super) direct_8x8: u8,
    pub(super) uses_cabac: u8,
    pub(super) has_bottom_order: u8,
    pub(super) slice_groups_minus_1: u8,
    pub(super) slice_group_kind: u8,
    pub(super) controls_filter: u8,
    pub(super) has_redundant_slices: u8,
    pub(super) reserved_b: u8,
    pub(super) slice_group_change_rate_minus_1: u16,
    pub(super) slice_groups: [u8; 810],
}

/// `DXVA_Qmatrix_H264`
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct H264Matrices {
    pub(super) small: [[u8; 16]; 6],
    pub(super) large: [[u8; 64]; 2],
}

/// `DXVA_PicParams_HEVC`
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct HevcPicture {
    pub(super) width_in_smallest_blocks: u16,
    pub(super) height_in_smallest_blocks: u16,
    pub(super) format: u16,
    pub(super) current: u8,
    pub(super) stored_pictures_minus_1: u8,
    pub(super) log2_smallest_coding_minus_3: u8,
    pub(super) log2_coding_range: u8,
    pub(super) log2_smallest_transform_minus_2: u8,
    pub(super) log2_transform_range: u8,
    pub(super) transform_depth_inter: u8,
    pub(super) transform_depth_intra: u8,
    pub(super) reference_sets: u8,
    pub(super) long_term_candidates: u8,
    pub(super) default_references_minus_1: [u8; 2],
    pub(super) initial_qp_minus_26: i8,
    pub(super) reference_source_count: u8,
    pub(super) reference_bits: u16,
    pub(super) reserved_2: u16,
    pub(super) tools: u32,
    pub(super) settings: u32,
    pub(super) chroma_offsets: [i8; 2],
    pub(super) tile_columns_minus_1: u8,
    pub(super) tile_rows_minus_1: u8,
    pub(super) column_widths_minus_1: [u16; 19],
    pub(super) row_heights_minus_1: [u16; 21],
    pub(super) qp_depth: u8,
    pub(super) deblocking_offsets: [i8; 2],
    pub(super) log2_parallel_merge_minus_2: u8,
    pub(super) order: i32,
    pub(super) references: [u8; 15],
    pub(super) reserved_5: u8,
    pub(super) orders: [i32; 15],
    /// Before and after the picture, and long-term ones.
    pub(super) sets: [[u8; 8]; 3],
    pub(super) reserved_6: [u16; 2],
    pub(super) report: u32,
}

/// `DXVA_Qmatrix_HEVC`
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct HevcMatrices {
    pub(super) sizes_4x4: [[u8; 16]; 6],
    pub(super) sizes_8x8: [[u8; 64]; 6],
    pub(super) sizes_16x16: [[u8; 64]; 6],
    pub(super) sizes_32x32: [[u8; 64]; 2],
    pub(super) dc_16x16: [u8; 6],
    pub(super) dc_32x32: [u8; 2],
}

/// `DXVA_segmentation_VP9`
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(super) struct Vp9Segmentation {
    pub(super) flags: u8,
    pub(super) tree: [u8; 7],
    pub(super) prediction: [u8; 3],
    pub(super) features: [[i16; 4]; 8],
    pub(super) masks: [u8; 8],
}

/// `DXVA_PicParams_VP9`
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub(super) struct Vp9Picture {
    pub(super) current: u8,
    pub(super) profile: u8,
    pub(super) flags: u16,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) bit_depth_luma_minus_8: u8,
    pub(super) bit_depth_chroma_minus_8: u8,
    pub(super) filter: u8,
    pub(super) reserved_8: u8,
    pub(super) stored: [u8; 8],
    pub(super) stored_widths: [u32; 8],
    pub(super) stored_heights: [u32; 8],
    pub(super) references: [u8; 3],
    pub(super) sign_bias: [i8; 4],
    pub(super) filter_level: i8,
    pub(super) filter_sharpness: i8,
    pub(super) control: u8,
    pub(super) reference_deltas: [i8; 4],
    pub(super) mode_deltas: [i8; 2],
    pub(super) quantizer: i16,
    /// Of DC of luma, and of DC and AC of chroma.
    pub(super) quantizer_deltas: [i8; 3],
    pub(super) segmentation: Vp9Segmentation,
    pub(super) log2_tile_columns: u8,
    pub(super) log2_tile_rows: u8,
    pub(super) header_size: u16,
    pub(super) compressed_size: u16,
    pub(super) reserved_16: u16,
    pub(super) reserved_32: u32,
    pub(super) report: u32,
}

/// `DXVA_PicEntry_AV1`
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Av1Reference {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) motion: [i32; 6],
    pub(super) motion_flags: u8,
    pub(super) slot: u8,
    pub(super) reserved: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Av1Tiles {
    pub(super) columns: u8,
    pub(super) rows: u8,
    pub(super) context_update: u16,
    pub(super) widths: [u16; 64],
    pub(super) heights: [u16; 64],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Av1Filters {
    pub(super) levels: [u8; 2],
    pub(super) level_u: u8,
    pub(super) level_v: u8,
    pub(super) sharpness: u8,
    pub(super) flags: u8,
    pub(super) reference_deltas: [i8; 8],
    pub(super) mode_deltas: [i8; 2],
    pub(super) delta_resolution: u8,
    pub(super) restoration: [u8; 3],
    pub(super) log2_restoration_units: [u16; 3],
    pub(super) reserved: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Av1Quantizers {
    pub(super) flags: u8,
    pub(super) base: u8,
    pub(super) y_dc_delta: i8,
    pub(super) u_dc_delta: i8,
    pub(super) v_dc_delta: i8,
    pub(super) u_ac_delta: i8,
    pub(super) v_ac_delta: i8,
    /// Of Y, U and V.
    pub(super) matrices: [u8; 3],
    pub(super) reserved: u16,
}

/// Of the constrained directional enhancement filter.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Av1Directions {
    pub(super) flags: u8,
    pub(super) luma: [u8; 8],
    pub(super) chroma: [u8; 8],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Av1Segmentation {
    pub(super) flags: u8,
    pub(super) reserved: [u8; 3],
    pub(super) masks: [u8; 8],
    pub(super) features: [[i16; 8]; 8],
}

/// Stays empty, as frames with grain are left to software.
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Av1Grain {
    pub(super) flags: u16,
    pub(super) seed: u16,
    pub(super) curves: [u8; 71],
    pub(super) coefficients: [u8; 74],
    pub(super) mixing: [u8; 4],
    pub(super) reserved: u8,
    pub(super) offsets: [i16; 2],
}

/// `DXVA_PicParams_AV1`
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Av1Picture {
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) largest_width: u32,
    pub(super) largest_height: u32,
    pub(super) current: u8,
    pub(super) super_resolution: u8,
    pub(super) bit_depth: u8,
    pub(super) profile: u8,
    pub(super) tiles: Av1Tiles,
    pub(super) tools: u32,
    pub(super) format: u8,
    pub(super) primary_reference: u8,
    pub(super) order: u8,
    pub(super) order_bits: u8,
    pub(super) references: [Av1Reference; 7],
    pub(super) stored: [u8; 8],
    pub(super) filters: Av1Filters,
    pub(super) quantizers: Av1Quantizers,
    pub(super) directions: Av1Directions,
    pub(super) interpolation: u8,
    pub(super) segmentation: Av1Segmentation,
    pub(super) grain: Av1Grain,
    pub(super) reserved: u32,
    pub(super) report: u32,
}

/// `DXVA_Tile_AV1`
#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct Av1Tile {
    pub(super) location: u32,
    pub(super) size: u32,
    pub(super) row: u16,
    pub(super) column: u16,
    pub(super) reserved_16: u16,
    /// Only for lists of tiles.
    pub(super) anchor: u8,
    pub(super) reserved_8: u8,
}
