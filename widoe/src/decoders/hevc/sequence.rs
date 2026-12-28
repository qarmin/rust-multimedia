//! Sequence parameter sets, ITU-T H.265 clause 7.3.2.2.

use std::ops::RangeInclusive;

use crate::decoders::hevc::{
    fault::{Fault, Outcome, ensure},
    reference_set::{ReferenceSet, parse_reference_set},
    scaling::ScalingFactors,
    screen_content::SequenceTools,
    unit::Fields,
    vui::Vui,
};

const MAX_SEQUENCE_SETS: u32 = 16;
const MAX_REFERENCE_SETS: u32 = 64;
const MAX_LONG_TERM_CANDIDATES: u32 = 32;
/// Pictures kept for reference and output, clause A.4.2.
pub const MAX_STORED_PICTURES: u32 = 16;
/// 8 bits with 8 more.
const MAX_EXTRA_BITS: u32 = 8;
const MAX_SIDE: u32 = 1 << 16;
const WHAT: &str = "HEVC sequence parameter set";

/// How many pictures have to be kept until they can be shown, clause C.5.2.
#[derive(Clone, Copy, Debug)]
pub struct Buffering {
    pub stored: u32,
    pub reordered: u32,
    /// Longest wait for output in pictures, `None` for no limit.
    pub latency: Option<u32>,
}

#[derive(Clone, Copy)]
pub struct PcmFormat {
    pub depths: [u32; 2],
    pub log2_smallest: u32,
    pub log2_largest: u32,
    pub is_unfiltered: bool,
}

#[derive(Clone, Copy)]
pub struct LongTermCandidate {
    pub order_lsb: u32,
    pub is_used: bool,
}

/// Tools of the range extensions, clause 7.4.3.2.2.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct RangeTools {
    pub rotates_skipped: bool,
    pub single_skip_context: bool,
    pub implicit_rdpcm: bool,
    pub explicit_rdpcm: bool,
    pub extended_precision: bool,
    pub no_intra_smoothing: bool,
    pub precise_offsets: bool,
    pub persistent_rice: bool,
    pub aligned_bypass: bool,
}

#[derive(Clone, Copy, Default)]
pub struct Window {
    pub left: u32,
    pub right: u32,
    pub top: u32,
    pub bottom: u32,
}

#[expect(clippy::struct_excessive_bools, reason = "independent flags of the format")]
pub struct Sequence {
    pub id: u32,
    /// Main, Main 10 or Main Still Picture, for which there are no extensions.
    pub has_first_profile: bool,
    pub temporal_layers: u32,
    pub is_temporally_nested: bool,
    pub chroma_format: u32,
    pub width: u32,
    pub height: u32,
    /// Cut away around the picture, in luma samples.
    pub window: Window,
    /// Of luma and chroma.
    pub depths: [u32; 2],
    pub log2_order_modulus: u32,
    pub buffering: Buffering,
    pub log2_smallest_coding: u32,
    pub log2_ctb: u32,
    pub log2_smallest_transform: u32,
    pub log2_largest_transform: u32,
    pub max_depth_inter: u32,
    pub max_depth_intra: u32,
    /// `None` when all factors are 16.
    pub scaling: Option<ScalingFactors>,
    pub has_asymmetric_partitions: bool,
    pub has_sample_offsets: bool,
    pub pcm: Option<PcmFormat>,
    pub reference_sets: Vec<ReferenceSet>,
    pub long_term_candidates: Option<Vec<LongTermCandidate>>,
    pub has_temporal_motion: bool,
    pub has_strong_smoothing: bool,
    pub vui: Vui,
    pub range: RangeTools,
    pub screen: SequenceTools,
}

impl Sequence {
    pub fn parse(payload: &[u8]) -> Outcome<Self> {
        let mut fields = Fields::new(payload);
        let fields = &mut fields;
        fields.skip(4);
        let last_layer = fields.bits(3);
        ensure(last_layer < 7, WHAT)?;
        let is_temporally_nested = fields.flag();
        let has_first_profile = parse_profile(fields, last_layer);
        let id = fields.up_to(MAX_SEQUENCE_SETS - 1, WHAT)?;
        let chroma_format = fields.up_to(3, WHAT)?;
        let has_separate_planes = chroma_format == 3 && fields.flag();
        let width = fields.up_to(MAX_SIDE, WHAT)?;
        let height = fields.up_to(MAX_SIDE, WHAT)?;
        ensure(width > 0 && height > 0, WHAT)?;
        let window = parse_window(fields, chroma_format, (width, height))?;
        let depths = [
            fields.up_to(MAX_EXTRA_BITS, WHAT)? + 8,
            fields.up_to(MAX_EXTRA_BITS, WHAT)? + 8,
        ];
        let log2_order_modulus = fields.up_to(12, WHAT)? + 4;
        let buffering = parse_buffering(fields, last_layer)?;

        let log2_smallest_coding = fields.up_to(3, WHAT)? + 3;
        let log2_ctb = log2_smallest_coding + fields.up_to(3, WHAT)?;
        let log2_smallest_transform = fields.up_to(3, WHAT)? + 2;
        let log2_largest_transform = log2_smallest_transform + fields.up_to(3, WHAT)?;
        ensure((4..=6).contains(&log2_ctb), WHAT)?;
        ensure(log2_smallest_transform < log2_smallest_coding, WHAT)?;
        ensure(log2_largest_transform <= log2_ctb.min(5), WHAT)?;
        let mask = (1 << log2_smallest_coding) - 1;
        ensure(width & mask == 0 && height & mask == 0, WHAT)?;
        let deepest = log2_ctb - log2_smallest_transform;
        let max_depth_inter = fields.up_to(deepest, WHAT)?;
        let max_depth_intra = fields.up_to(deepest, WHAT)?;

        let has_scaling = fields.flag();
        let scaling = if !has_scaling {
            None
        } else if fields.flag() {
            Some(ScalingFactors::parse(fields)?)
        } else {
            Some(ScalingFactors::standard())
        };
        let has_asymmetric_partitions = fields.flag();
        let has_sample_offsets = fields.flag();
        let pcm = if fields.flag() {
            Some(parse_pcm(fields, depths, log2_ctb)?)
        } else {
            None
        };
        let count = fields.up_to(MAX_REFERENCE_SETS, WHAT)?;
        let mut reference_sets = Vec::with_capacity(count as usize);
        for _ in 0..count {
            let set = parse_reference_set(fields, &reference_sets, false)?;
            reference_sets.push(set);
        }
        let long_term_candidates = if fields.flag() {
            let count = fields.up_to(MAX_LONG_TERM_CANDIDATES, WHAT)?;
            let candidate = |_| LongTermCandidate {
                order_lsb: fields.bits(log2_order_modulus),
                is_used: fields.flag(),
            };
            Some((0..count).map(candidate).collect())
        } else {
            None
        };
        let has_temporal_motion = fields.flag();
        let has_strong_smoothing = fields.flag();
        let has_vui = fields.flag();
        fields.finish()?;
        let extended = (!has_first_profile).then_some((chroma_format, depths));
        let (vui, range, screen) = match parse_end(fields, has_vui, extended, last_layer) {
            // pictures can be decoded without these, which some encoders write wrongly
            Err(Fault::Truncated | Fault::Invalid(_)) => Default::default(),
            end => end?,
        };
        if has_separate_planes {
            return Err(Fault::Unsupported("with separate color planes"));
        }
        Ok(Self {
            id,
            has_first_profile,
            temporal_layers: last_layer + 1,
            is_temporally_nested,
            chroma_format,
            width,
            height,
            window,
            depths,
            log2_order_modulus,
            buffering,
            log2_smallest_coding,
            log2_ctb,
            log2_smallest_transform,
            log2_largest_transform,
            max_depth_inter,
            max_depth_intra,
            scaling,
            has_asymmetric_partitions,
            has_sample_offsets,
            pcm,
            reference_sets,
            long_term_candidates,
            has_temporal_motion,
            has_strong_smoothing,
            vui,
            range,
            screen,
        })
    }

    pub const fn shown_size(&self) -> (u32, u32) {
        (
            self.width - self.window.left - self.window.right,
            self.height - self.window.top - self.window.bottom,
        )
    }

    pub const fn columns(&self) -> u32 {
        self.width.div_ceil(1 << self.log2_ctb)
    }

    pub const fn rows(&self) -> u32 {
        self.height.div_ceil(1 << self.log2_ctb)
    }

    /// Shifts from luma to chroma positions, across and down.
    pub const fn chroma_shifts(&self) -> (u32, u32) {
        shifts_of(self.chroma_format)
    }
}

const fn shifts_of(chroma_format: u32) -> (u32, u32) {
    match chroma_format {
        1 => (1, 1),
        2 => (1, 0),
        _ => (0, 0),
    }
}

/// `extended` has the format of chroma and the depths of a sequence that may have extensions.
fn parse_end(
    fields: &mut Fields<'_>,
    has_vui: bool,
    extended: Option<(u32, [u32; 2])>,
    last_layer: u32,
) -> Outcome<(Vui, RangeTools, SequenceTools)> {
    let vui = if has_vui {
        Vui::parse(fields, last_layer)?
    } else {
        Vui::default()
    };
    let (range, screen) = match extended {
        Some((chroma_format, depths)) => parse_extensions(fields, chroma_format, depths)?,
        None => Default::default(),
    };
    fields.finish()?;
    Ok((vui, range, screen))
}

/// `profile_tier_level()`, clause 7.3.3. What a stream needs follows from its other fields, except whether extensions
/// may be used: tells if the profile is one of those of the first version.
fn parse_profile(fields: &mut Fields<'_>, last_layer: u32) -> bool {
    const FIRST_PROFILES: RangeInclusive<u32> = 1..=3;
    const PROFILE_BITS: u32 = 88;
    const LEVEL_BITS: u32 = 8;
    fields.skip(3);
    let profile = fields.bits(5);
    fields.skip(PROFILE_BITS - 8 + LEVEL_BITS);
    let has_first_profile = FIRST_PROFILES.contains(&profile);
    if last_layer == 0 {
        return has_first_profile;
    }
    let present: [_; 8] = std::array::from_fn(|_| (fields.flag(), fields.flag()));
    for &(has_profile, has_level) in &present[..last_layer as usize] {
        fields.skip(if has_profile { PROFILE_BITS } else { 0 });
        fields.skip(if has_level { LEVEL_BITS } else { 0 });
    }
    has_first_profile
}

fn parse_window(fields: &mut Fields<'_>, chroma_format: u32, (width, height): (u32, u32)) -> Outcome<Window> {
    if !fields.flag() {
        return Ok(Window::default());
    }
    let (across, down) = shifts_of(chroma_format);
    let window = Window {
        left: fields.up_to(MAX_SIDE, WHAT)? << across,
        right: fields.up_to(MAX_SIDE, WHAT)? << across,
        top: fields.up_to(MAX_SIDE, WHAT)? << down,
        bottom: fields.up_to(MAX_SIDE, WHAT)? << down,
    };
    ensure(
        window.left + window.right < width && window.top + window.bottom < height,
        WHAT,
    )?;
    Ok(window)
}

/// What the highest temporal layer needs, as all layers are decoded.
fn parse_buffering(fields: &mut Fields<'_>, last_layer: u32) -> Outcome<Buffering> {
    let count = if fields.flag() { last_layer + 1 } else { 1 };
    let mut last = Buffering {
        stored: 1,
        reordered: 0,
        latency: None,
    };
    for _ in 0..count {
        let stored = fields.up_to(MAX_STORED_PICTURES - 1, WHAT)? + 1;
        let reordered = fields.up_to(MAX_STORED_PICTURES - 1, WHAT)?;
        let latency = fields.unsigned()?;
        last = Buffering {
            stored: stored.max(reordered + 1),
            reordered,
            latency: latency.checked_sub(1).map(|more| reordered.saturating_add(more)),
        };
    }
    Ok(last)
}

fn parse_pcm(fields: &mut Fields<'_>, depths: [u32; 2], largest: u32) -> Outcome<PcmFormat> {
    let own_depths = [fields.bits(4) + 1, fields.bits(4) + 1];
    ensure(own_depths[0] <= depths[0] && own_depths[1] <= depths[1], WHAT)?;
    let log2_smallest = fields.up_to(2, WHAT)? + 3;
    let log2_largest = log2_smallest + fields.up_to(2, WHAT)?;
    // the smallest one may be below that of coding blocks, as in early versions of `DBLK_A_MAIN10_VIXS`
    ensure(log2_largest <= largest.min(5), WHAT)?;
    Ok(PcmFormat {
        depths: own_depths,
        log2_smallest,
        log2_largest,
        is_unfiltered: fields.flag(),
    })
}

fn parse_extensions(
    fields: &mut Fields<'_>,
    chroma_format: u32,
    depths: [u32; 2],
) -> Outcome<(RangeTools, SequenceTools)> {
    let (mut range, mut screen) = (RangeTools::default(), SequenceTools::default());
    if !fields.flag() {
        return Ok((range, screen));
    }
    let [has_range, has_layers, has_depth, has_screen_content] = std::array::from_fn(|_| fields.flag());
    fields.skip(4);
    if has_range {
        range = RangeTools {
            rotates_skipped: fields.flag(),
            single_skip_context: fields.flag(),
            implicit_rdpcm: fields.flag(),
            explicit_rdpcm: fields.flag(),
            extended_precision: fields.flag(),
            no_intra_smoothing: fields.flag(),
            precise_offsets: fields.flag(),
            persistent_rice: fields.flag(),
            aligned_bypass: fields.flag(),
        };
    }
    if has_layers {
        fields.skip(1);
    }
    // the extension for depth is only used by layers that are not decoded
    if has_screen_content && !has_depth {
        screen = SequenceTools::parse(fields, chroma_format, depths, WHAT)?;
    }
    Ok((range, screen))
}
