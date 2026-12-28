//! Headers of a sequence: sections 6.1 and 6.2 of SMPTE ST 421 for the advanced profile, annex J for the others.

use crate::decoders::common::{
    blocks::bits::BitReader,
    media::{ColorInfo, PixelAspect},
};

/// Why something is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Refusal {
    Malformed(&'static str),
    Unsupported(&'static str),
}

pub(super) type Parsed<T> = Result<T, Refusal>;

pub(super) const fn malformed<T>(what: &'static str) -> Parsed<T> {
    Err(Refusal::Malformed(what))
}

pub(super) const fn unsupported<T>(what: &'static str) -> Parsed<T> {
    Err(Refusal::Unsupported(what))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Profile {
    Simple,
    Main,
    Advanced,
}

impl Profile {
    /// From the two bits of the advanced profile, which the other headers follow with two that are zero.
    const fn from_bits(bits: u32) -> Self {
        match bits {
            0 => Self::Simple,
            1 => Self::Main,
            _ => Self::Advanced,
        }
    }
}

/// Where the kind of quantizer is chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuantizerChoice {
    /// Follows from its size.
    Implicit,
    PerPicture,
    AlwaysNonUniform,
    AlwaysUniform,
}

/// How much the quantizer may change within a picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuantizerChanges {
    None,
    PerPicture,
    AlwaysEdges,
}

/// Tools that are switched on, in the advanced profile by the entry points.
#[derive(Debug, Clone, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent switches of the format")]
pub(super) struct Tools {
    pub(super) loop_filter: bool,
    /// Chroma vectors only at half samples.
    pub(super) fast_chroma: bool,
    pub(super) extended_motion: bool,
    pub(super) extended_differences: bool,
    pub(super) quantizer_changes: QuantizerChanges,
    pub(super) variable_transform: bool,
    pub(super) overlap: bool,
    pub(super) quantizer: QuantizerChoice,
    pub(super) pan_scan: bool,
    pub(super) reference_distance: bool,
    /// Factors that stretch luma and chroma after decoding.
    pub(super) range_maps: [Option<u8>; 2],
    /// Pictures may have a smaller size.
    pub(super) multiple_resolutions: bool,
    pub(super) sync_markers: bool,
    pub(super) range_reduction: bool,
    pub(super) bidirectional: bool,
    /// Written before the format was final, which the standard does not describe. Two differences were found by comparing
    /// decoded pictures.
    pub(super) is_early: bool,
}

/// Settings of the advanced profile that say which fields a picture header has.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[expect(clippy::struct_excessive_bools, reason = "independent switches of the format")]
pub(super) struct Presentation {
    pub(super) pulldown: bool,
    pub(super) interlaced: bool,
    pub(super) frame_counter: bool,
    /// Progressive frames in two parts.
    pub(super) segmented: bool,
    pub(super) postprocessing: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Sequence {
    pub(super) profile: Profile,
    /// Of the coded pictures.
    pub(super) width: u32,
    pub(super) height: u32,
    largest: (u32, u32),
    pub(super) presentation: Presentation,
    pub(super) interpolation_flag: bool,
    leaky_buckets: u32,
    pub(super) color: ColorInfo,
    pub(super) pixel_aspect: Option<PixelAspect>,
    /// Missing until the first entry point of the advanced profile.
    pub(super) tools: Option<Tools>,
}

/// Bytes of the settings of the simple and main profile in containers.
pub(super) const SHORT_HEADER: usize = 4;
const ASPECT_RATIO_FOLLOWS: u32 = 15;

const fn quantizer_choice(bits: u32) -> QuantizerChoice {
    match bits {
        0 => QuantizerChoice::Implicit,
        1 => QuantizerChoice::PerPicture,
        2 => QuantizerChoice::AlwaysNonUniform,
        _ => QuantizerChoice::AlwaysUniform,
    }
}

const fn quantizer_changes(bits: u32) -> Parsed<QuantizerChanges> {
    match bits {
        0 => Ok(QuantizerChanges::None),
        1 => Ok(QuantizerChanges::PerPicture),
        2 => Ok(QuantizerChanges::AlwaysEdges),
        _ => malformed("VC-1 quantizer changes"),
    }
}

fn read_size(bits: &mut BitReader<'_>) -> (u32, u32) {
    let mut half = || (bits.read(12) + 1) * 2;
    (half(), half())
}

impl Sequence {
    /// From the settings that containers keep for the simple and main profile, without the size.
    pub(super) fn parse_short(data: &[u8], (width, height): (u32, u32)) -> Parsed<Self> {
        if data.is_empty() {
            return unsupported("WMV3 without its configuration");
        }
        if data.len() < SHORT_HEADER {
            return malformed("WMV3 configuration");
        }
        let mut bits = BitReader::new(data);
        let profile = Profile::from_bits(bits.read(2));
        bits.skip(2);
        if profile == Profile::Advanced {
            return unsupported("complex profile of WMV3");
        }
        // frame and bit rate for postprocessing
        bits.skip(3 + 5);
        let loop_filter = bits.flag();
        let has_intra_tables = bits.flag();
        let multiple_resolutions = bits.flag();
        let has_final_transform = bits.flag();
        let fast_chroma = bits.flag();
        let extended_motion = bits.flag();
        let changes = quantizer_changes(bits.read(2))?;
        let variable_transform = bits.flag();
        let has_other_tables = bits.flag();
        let overlap = bits.flag();
        let sync_markers = bits.flag();
        let range_reduction = bits.flag();
        let bidirectional = bits.read(3) != 0;
        let quantizer = quantizer_choice(bits.read(2));
        let interpolation_flag = bits.flag();
        let is_final = bits.flag();
        if has_intra_tables || !has_final_transform || has_other_tables {
            return unsupported("tools of WMV3 from before the standard");
        }
        Ok(Self {
            profile,
            width,
            height,
            largest: (width, height),
            presentation: Presentation::default(),
            interpolation_flag,
            leaky_buckets: 0,
            color: ColorInfo::default(),
            pixel_aspect: None,
            tools: Some(Tools {
                loop_filter,
                fast_chroma,
                extended_motion,
                extended_differences: false,
                quantizer_changes: changes,
                variable_transform,
                overlap,
                quantizer,
                pan_scan: false,
                reference_distance: false,
                range_maps: [None, None],
                multiple_resolutions,
                sync_markers,
                range_reduction,
                bidirectional,
                is_early: !is_final,
            }),
        })
    }

    /// A sequence header of the advanced profile, the start code left out.
    pub(super) fn parse(bits: &mut BitReader<'_>) -> Parsed<Self> {
        if Profile::from_bits(bits.read(2)) != Profile::Advanced {
            return malformed("VC-1 profile");
        }
        bits.skip(3); // level
        if bits.read(2) != 1 {
            return malformed("VC-1 chroma format");
        }
        bits.skip(3 + 5); // frame and bit rate for postprocessing
        let postprocessing = bits.flag();
        let largest = read_size(bits);
        let pulldown = bits.flag();
        let interlaced = bits.flag();
        let frame_counter = bits.flag();
        let interpolation_flag = bits.flag();
        bits.skip(1);
        let segmented = bits.flag();
        let (color, pixel_aspect) = if bits.flag() {
            read_display(bits)
        } else {
            Default::default()
        };
        let mut leaky_buckets = 0;
        if bits.flag() {
            leaky_buckets = bits.read(5);
            bits.skip(4 + 4 + leaky_buckets * (16 + 16));
        }
        if bits.is_overread() {
            return malformed("VC-1 sequence header");
        }
        Ok(Self {
            profile: Profile::Advanced,
            width: largest.0,
            height: largest.1,
            largest,
            presentation: Presentation {
                pulldown,
                interlaced,
                frame_counter,
                segmented,
                postprocessing,
            },
            interpolation_flag,
            leaky_buckets,
            color,
            pixel_aspect,
            tools: None,
        })
    }

    /// An entry point, the start code left out.
    pub(super) fn read_entry_point(&mut self, bits: &mut BitReader<'_>) -> Parsed<()> {
        bits.skip(2); // whether the link to the pictures before is needed, and broken
        let pan_scan = bits.flag();
        let reference_distance = bits.flag();
        let loop_filter = bits.flag();
        let fast_chroma = bits.flag();
        let extended_motion = bits.flag();
        let quantizer_changes = quantizer_changes(bits.read(2))?;
        let variable_transform = bits.flag();
        let overlap = bits.flag();
        let quantizer = quantizer_choice(bits.read(2));
        bits.skip(8 * self.leaky_buckets);
        let size = if bits.flag() { read_size(bits) } else { self.largest };
        let extended_differences = extended_motion && bits.flag();
        let range_maps = [(); 2].map(|()| bits.flag().then(|| bits.read(3) as u8));
        if bits.is_overread() || size.0 > self.largest.0 || size.1 > self.largest.1 {
            return malformed("VC-1 entry point");
        }
        (self.width, self.height) = size;
        self.tools = Some(Tools {
            loop_filter,
            fast_chroma,
            extended_motion,
            extended_differences,
            quantizer_changes,
            variable_transform,
            overlap,
            quantizer,
            pan_scan,
            reference_distance,
            range_maps,
            multiple_resolutions: false,
            sync_markers: false,
            range_reduction: false,
            bidirectional: true,
            is_early: false,
        });
        Ok(())
    }
}

/// Colours and the shape of a sample. Size and rate only matter to a player.
fn read_display(bits: &mut BitReader<'_>) -> (ColorInfo, Option<PixelAspect>) {
    bits.skip(14 + 14);
    let pixel_aspect = match bits.flag().then(|| bits.read(4)) {
        Some(ASPECT_RATIO_FOLLOWS) => PixelAspect::new(bits.read(8) + 1, bits.read(8) + 1),
        Some(code) => PixelAspect::from_h273(code as u8),
        None => None,
    };
    if bits.flag() {
        let is_explicit = bits.flag();
        bits.skip(if is_explicit { 16 } else { 8 + 4 });
    }
    if bits.flag() {
        let codes = std::array::from_fn(|_| bits.read(8) as u8);
        return (ColorInfo::from_h273(false, codes), pixel_aspect);
    }
    (ColorInfo::default(), pixel_aspect)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_header() {
        let sequence = Sequence::parse_short(&[0x4D, 0xF1, 0x0A, 0x11], (320, 240)).unwrap();
        let tools = sequence.tools.unwrap();
        assert_eq!(sequence.profile, Profile::Main);
        assert!(tools.variable_transform && tools.overlap && tools.bidirectional && !tools.loop_filter);
        assert_eq!(tools.quantizer_changes, QuantizerChanges::None);
        assert_eq!(tools.quantizer, QuantizerChoice::Implicit);
    }

    #[test]
    fn unknown_profiles_are_no_damage() {
        let refusal = Sequence::parse_short(&[0x8E, 0, 0, 0], (320, 240)).unwrap_err();
        assert!(matches!(refusal, Refusal::Unsupported(_)));
        let refusal = Sequence::parse_short(&[0x10, 0, 0, 0], (320, 240)).unwrap_err();
        assert!(matches!(refusal, Refusal::Unsupported(_)));
    }
}
