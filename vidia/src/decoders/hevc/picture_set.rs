//! Picture parameter sets, ITU-T H.265 clause 7.3.2.3.

use crate::decoders::hevc::{
    fault::{Outcome, ensure},
    scaling::ScalingFactors,
    screen_content::PictureTools,
    sequence::Sequence,
    unit::Fields,
};

const MAX_PICTURE_SETS: u32 = 64;
const MAX_SEQUENCE_SETS: u32 = 16;
const MAX_ACTIVE: u32 = 15;
const MAX_CHROMA_QP_OFFSET: i32 = 12;
const MAX_FILTER_OFFSET: i32 = 6;
/// Table A.8 allows 20 columns and 22 rows, extended formats more.
const MAX_TILES: u32 = 256;
const WHAT: &str = "HEVC picture parameter set";

/// Where the picture is cut into tiles. `None` for sizes that divide it evenly.
#[derive(Clone)]
pub struct Tiles {
    pub columns: u32,
    pub rows: u32,
    /// Widths and heights of all but the last, in coding tree blocks.
    pub explicit: Option<(Vec<u32>, Vec<u32>)>,
    pub filters_across: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Deblocking {
    pub is_disabled: bool,
    /// Offsets of beta and tc, already doubled.
    pub beta: i32,
    pub tc: i32,
}

#[expect(clippy::struct_excessive_bools, reason = "independent flags of the format")]
pub struct PictureSet {
    pub id: u32,
    pub sequence: u32,
    pub has_dependent_segments: bool,
    pub has_output_flag: bool,
    pub extra_slice_bits: u32,
    pub hides_signs: bool,
    pub has_context_choice: bool,
    pub default_active: [u32; 2],
    pub initial_qp: i32,
    pub is_intra_constrained: bool,
    pub skips_transforms: bool,
    /// How many times a coding tree block is split into areas with a QP of their own, `None` without changes of QP.
    pub qp_depth: Option<u32>,
    pub chroma_qp_offsets: [i32; 2],
    pub has_slice_chroma_offsets: bool,
    pub weights_forward: bool,
    pub weights_both: bool,
    pub has_lossless_blocks: bool,
    pub tiles: Option<Tiles>,
    pub has_wavefronts: bool,
    pub filters_across_slices: bool,
    pub overrides_deblocking: bool,
    pub deblocking: Deblocking,
    pub scaling: Option<ScalingFactors>,
    pub modifies_lists: bool,
    pub log2_parallel_merge: u32,
    pub has_header_extension: bool,
    extension: Outcome<PictureExtension>,
}

/// Fields of the extensions for more formats and for screen content.
pub struct PictureExtension {
    pub log2_largest_skipped: u32,
    pub predicts_across_planes: bool,
    /// Depth of the areas with an own choice, and the offsets for Cb and Cr to choose from.
    pub chroma_qp_choice: Option<(u32, Vec<[i32; 2]>)>,
    /// Of luma and chroma.
    pub log2_offset_scales: [u32; 2],
    pub screen: PictureTools,
}

const NO_EXTENSION: PictureExtension = PictureExtension {
    log2_largest_skipped: 2,
    predicts_across_planes: false,
    chroma_qp_choice: None,
    log2_offset_scales: [0, 0],
    screen: PictureTools::NONE,
};

impl PictureSet {
    pub fn parse(payload: &[u8]) -> Outcome<Self> {
        let mut fields = Fields::new(payload);
        let fields = &mut fields;
        let id = fields.up_to(MAX_PICTURE_SETS - 1, WHAT)?;
        let sequence = fields.up_to(MAX_SEQUENCE_SETS - 1, WHAT)?;
        let has_dependent_segments = fields.flag();
        let has_output_flag = fields.flag();
        let extra_slice_bits = fields.bits(3);
        let hides_signs = fields.flag();
        let has_context_choice = fields.flag();
        let default_active = [
            fields.up_to(MAX_ACTIVE - 1, WHAT)? + 1,
            fields.up_to(MAX_ACTIVE - 1, WHAT)? + 1,
        ];
        let initial_qp = fields.between(-(26 + 48), 25, WHAT)? + 26;
        let is_intra_constrained = fields.flag();
        let skips_transforms = fields.flag();
        let qp_depth = if fields.flag() {
            Some(fields.up_to(3, WHAT)?)
        } else {
            None
        };
        let mut chroma_offset = || fields.between(-MAX_CHROMA_QP_OFFSET, MAX_CHROMA_QP_OFFSET, WHAT);
        let chroma_qp_offsets = [chroma_offset()?, chroma_offset()?];
        let has_slice_chroma_offsets = fields.flag();
        let weights_forward = fields.flag();
        let weights_both = fields.flag();
        let has_lossless_blocks = fields.flag();
        let has_tiles = fields.flag();
        let has_wavefronts = fields.flag();
        let tiles = if has_tiles { Some(parse_tiles(fields)?) } else { None };
        let filters_across_slices = fields.flag();
        let mut overrides_deblocking = false;
        let deblocking = if fields.flag() {
            overrides_deblocking = fields.flag();
            Deblocking::parse(fields)?
        } else {
            Deblocking {
                is_disabled: false,
                beta: 0,
                tc: 0,
            }
        };
        let scaling = if fields.flag() {
            Some(ScalingFactors::parse(fields)?)
        } else {
            None
        };
        let modifies_lists = fields.flag();
        let log2_parallel_merge = fields.up_to(4, WHAT)? + 2;
        let has_header_extension = fields.flag();
        let has_extension = fields.flag();
        fields.finish()?;
        let extension = if has_extension {
            PictureExtension::parse(fields, skips_transforms)
        } else {
            Ok(NO_EXTENSION)
        };
        Ok(Self {
            id,
            sequence,
            has_dependent_segments,
            has_output_flag,
            extra_slice_bits,
            hides_signs,
            has_context_choice,
            default_active,
            initial_qp,
            is_intra_constrained,
            skips_transforms,
            qp_depth,
            chroma_qp_offsets,
            has_slice_chroma_offsets,
            weights_forward,
            weights_both,
            has_lossless_blocks,
            tiles,
            has_wavefronts,
            filters_across_slices,
            overrides_deblocking,
            deblocking,
            scaling,
            modifies_lists,
            log2_parallel_merge,
            has_header_extension,
            extension,
        })
    }

    /// Streams of the first profiles were made when nobody knew what stands behind the flag for extensions: those that
    /// use it to test decoders have anything there.
    pub fn extension(&self, sequence: &Sequence) -> Outcome<&PictureExtension> {
        if sequence.has_first_profile {
            Ok(&NO_EXTENSION)
        } else {
            self.extension.as_ref().map_err(|&fault| fault)
        }
    }
}

impl PictureExtension {
    /// Whether the picture that refers to itself also exists behind the filters, `TwoVersionsOfCurrDecPicFlag`.
    pub const fn has_two_versions(&self, set: &PictureSet, sequence: &Sequence) -> bool {
        self.screen.refers_to_itself
            && (sequence.has_sample_offsets || !set.deblocking.is_disabled || set.overrides_deblocking)
    }

    fn parse(fields: &mut Fields<'_>, skips_transforms: bool) -> Outcome<Self> {
        let mut extension = NO_EXTENSION;
        const MAX_CHOICES: u32 = 6;
        let [has_range, has_layers, has_depth, has_screen_content] = std::array::from_fn(|_| fields.flag());
        fields.skip(4);
        if has_range {
            if skips_transforms {
                // larger than any block in the conformance stream `PERSIST_RPARAM_A_RExt_Sony_1`
                extension.log2_largest_skipped = fields.unsigned()?.min(3) + 2;
            }
            extension.predicts_across_planes = fields.flag();
            if fields.flag() {
                let depth = fields.up_to(3, WHAT)?;
                let count = fields.up_to(MAX_CHOICES - 1, WHAT)? + 1;
                let mut offset = || fields.between(-MAX_CHROMA_QP_OFFSET, MAX_CHROMA_QP_OFFSET, WHAT);
                let offsets = (0..count).map(|_| Ok([offset()?, offset()?])).collect::<Outcome<_>>()?;
                extension.chroma_qp_choice = Some((depth, offsets));
            }
            extension.log2_offset_scales = [fields.up_to(6, WHAT)?, fields.up_to(6, WHAT)?];
        }
        // extensions for layers and depth have no use in the base layer, and what follows them stays unknown
        if has_screen_content && !has_layers && !has_depth {
            extension.screen = PictureTools::parse(fields, WHAT)?;
        }
        fields.finish()?;
        Ok(extension)
    }
}

impl Deblocking {
    /// From the flag that switches the filter off on, clauses 7.3.2.3.1 and 7.3.6.1.
    pub fn parse(fields: &mut Fields<'_>) -> Outcome<Self> {
        let is_disabled = fields.flag();
        let mut offset = || {
            if is_disabled {
                Ok(0)
            } else {
                Ok(2 * fields.between(-MAX_FILTER_OFFSET, MAX_FILTER_OFFSET, WHAT)?)
            }
        };
        Ok(Self {
            is_disabled,
            beta: offset()?,
            tc: offset()?,
        })
    }
}

fn parse_tiles(fields: &mut Fields<'_>) -> Outcome<Tiles> {
    let columns = fields.up_to(MAX_TILES - 1, WHAT)? + 1;
    let rows = fields.up_to(MAX_TILES - 1, WHAT)? + 1;
    ensure(columns > 1 || rows > 1, WHAT)?;
    let explicit = if fields.flag() {
        None
    } else {
        let mut sizes = |count: u32| -> Outcome<Vec<u32>> {
            (1..count)
                .map(|_| Ok(fields.up_to(u32::from(u16::MAX), WHAT)? + 1))
                .collect()
        };
        Some((sizes(columns)?, sizes(rows)?))
    };
    Ok(Tiles {
        columns,
        rows,
        explicit,
        filters_across: fields.flag(),
    })
}
