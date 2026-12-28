//! What a file of HDR10 tells about the screen it was made on and about its brightest light: static metadata of SMPTE ST
//! 2086 and CTA-861.3, which each container and codec writes in a way of its own.

/// Numbers are those that HEVC and MP4 store, so that nothing is rounded on the way between them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MasteringScreen {
    /// x and y of red, green and blue in the diagram of CIE 1931, in steps of 1/50000.
    pub primaries: [[u16; 2]; 3],
    /// The same of white.
    pub white: [u16; 2],
    /// In 1/10000 of a candela per square metre.
    pub max_luminance: u32,
    pub min_luminance: u32,
}

/// In candelas per square metre.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ContentLight {
    /// Of the brightest sample, `MaxCLL`; 0 when it is unknown.
    pub max_content: u16,
    /// Of the brightest picture on average, `MaxFALL`; 0 when it is unknown.
    pub max_average: u16,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct HdrInfo {
    pub screen: Option<MasteringScreen>,
    pub content: Option<ContentLight>,
}

/// Turns a fixed point number into one with another unit, rounded.
fn rescaled(value: u32, from: u32, to: u32) -> u32 {
    let scaled = (u64::from(value) * u64::from(to) + u64::from(from / 2)) / u64::from(from);
    u32::try_from(scaled).unwrap_or(u32::MAX)
}

/// Eight 16 bit numbers and two of 32 bits, the form of every binary description.
fn split(bytes: &[u8]) -> Option<([[u16; 2]; 4], [u32; 2])> {
    const POINT_BYTES: usize = 16;
    let (points, luminances) = bytes.get(..MasteringScreen::BYTES)?.split_at_checked(POINT_BYTES)?;
    let mut shorts = points.as_chunks().0.iter().map(|bytes| u16::from_be_bytes(*bytes));
    let mut longs = luminances.as_chunks().0.iter().map(|bytes| u32::from_be_bytes(*bytes));
    let mut point = || Some([shorts.next()?, shorts.next()?]);
    Some(([point()?, point()?, point()?, point()?], [longs.next()?, longs.next()?]))
}

fn joined(points: [[u16; 2]; 4], luminances: [u32; 2]) -> Vec<u8> {
    let points = points.into_iter().flatten().flat_map(u16::to_be_bytes);
    points
        .chain(luminances.into_iter().flat_map(u32::to_be_bytes))
        .collect()
}

impl MasteringScreen {
    pub const CHROMATICITY_UNITS: u16 = 50_000;
    pub const LUMINANCE_UNITS: u32 = 10_000;
    pub const BYTES: usize = 24;
    /// Units of the numbers with 16, 8 and 14 binary digits behind the point.
    const FIXED_CHROMATICITY: u32 = 1 << 16;
    const FIXED_MAX: u32 = 1 << 8;
    const FIXED_MIN: u32 = 1 << 14;

    /// From `mastering_display_colour_volume` of H.264 and HEVC and the box `mdcv` of MP4.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let ([green, blue, red, white], [max_luminance, min_luminance]) = split(bytes)?;
        Self {
            primaries: [red, green, blue],
            white,
            max_luminance,
            min_luminance,
        }
        .if_told()
    }

    pub fn to_bytes(self) -> Vec<u8> {
        let [red, green, blue] = self.primaries;
        joined([green, blue, red, self.white], [self.max_luminance, self.min_luminance])
    }

    /// From `metadata_hdr_mdcv` of AV1 and the box `SmDm`, which count in other units.
    pub fn from_fixed_point(bytes: &[u8]) -> Option<Self> {
        let (points, [max, min]) = split(bytes)?;
        let units = u32::from(Self::CHROMATICITY_UNITS);
        let [red, green, blue, white] = points.map(|point| {
            // a number below one stays below 50000
            point.map(|value| rescaled(value.into(), Self::FIXED_CHROMATICITY, units) as u16)
        });
        Self {
            primaries: [red, green, blue],
            white,
            max_luminance: rescaled(max, Self::FIXED_MAX, Self::LUMINANCE_UNITS),
            min_luminance: rescaled(min, Self::FIXED_MIN, Self::LUMINANCE_UNITS),
        }
        .if_told()
    }

    pub fn to_fixed_point(self) -> Vec<u8> {
        let units = u32::from(Self::CHROMATICITY_UNITS);
        let point = |point: [u16; 2]| {
            point.map(|value| {
                let fixed = rescaled(value.into(), units, Self::FIXED_CHROMATICITY);
                u16::try_from(fixed).unwrap_or(u16::MAX)
            })
        };
        let [red, green, blue] = self.primaries.map(point);
        let max = rescaled(self.max_luminance, Self::LUMINANCE_UNITS, Self::FIXED_MAX);
        let min = rescaled(self.min_luminance, Self::LUMINANCE_UNITS, Self::FIXED_MIN);
        joined([red, green, blue, point(self.white)], [max, min])
    }

    /// Red, green, blue and white as parts of one, then both luminances in candelas per square metre.
    pub fn from_real(points: [[f64; 2]; 4], [max, min]: [f64; 2]) -> Option<Self> {
        let [red, green, blue, white] =
            points.map(|point| point.map(|value| (value * f64::from(Self::CHROMATICITY_UNITS)).round() as u16));
        let luminance = |value: f64| (value * f64::from(Self::LUMINANCE_UNITS)).round() as u32;
        Self {
            primaries: [red, green, blue],
            white,
            max_luminance: luminance(max),
            min_luminance: luminance(min),
        }
        .if_told()
    }

    pub fn to_real(self) -> ([[f64; 2]; 4], [f64; 2]) {
        let [red, green, blue] = self.primaries;
        let points = [red, green, blue, self.white];
        (
            points.map(|point| point.map(|value| f64::from(value) / f64::from(Self::CHROMATICITY_UNITS))),
            [self.max_luminance, self.min_luminance].map(|value| f64::from(value) / f64::from(Self::LUMINANCE_UNITS)),
        )
    }

    /// Some programs write a description of nothing but zeros.
    fn if_told(self) -> Option<Self> {
        (self.max_luminance > self.min_luminance && self.white != [0; 2]).then_some(self)
    }
}

impl ContentLight {
    pub const BYTES: usize = 4;

    /// From `content_light_level_info` of H.264 and HEVC, `metadata_hdr_cll` of AV1 and the box `clli` of MP4.
    pub fn from_bytes(bytes: &[u8]) -> Option<Self> {
        let [content_high, content_low, average_high, average_low] = *bytes.first_chunk::<{ Self::BYTES }>()?;
        Self::new(
            u16::from_be_bytes([content_high, content_low]),
            u16::from_be_bytes([average_high, average_low]),
        )
    }

    /// `None` when both are unknown.
    pub fn new(max_content: u16, max_average: u16) -> Option<Self> {
        (max_content > 0 || max_average > 0).then_some(Self {
            max_content,
            max_average,
        })
    }

    pub fn to_bytes(self) -> Vec<u8> {
        [self.max_content, self.max_average]
            .into_iter()
            .flat_map(u16::to_be_bytes)
            .collect()
    }
}

impl HdrInfo {
    /// What is not told here is taken from `other`.
    #[must_use]
    pub fn or(self, other: Self) -> Self {
        Self {
            screen: self.screen.or(other.screen),
            content: self.content.or(other.content),
        }
    }

    pub const fn is_complete(&self) -> bool {
        self.screen.is_some() && self.content.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SCREEN: MasteringScreen = MasteringScreen {
        primaries: [[34_000, 16_000], [13_250, 34_500], [7_500, 3_000]],
        white: [15_635, 16_450],
        max_luminance: 10_000_000,
        min_luminance: 1,
    };

    #[test]
    fn every_form_keeps_the_screen() {
        assert_eq!(MasteringScreen::from_bytes(&SCREEN.to_bytes()), Some(SCREEN));
        assert_eq!(
            SCREEN.to_bytes().first_chunk(),
            Some(&[0x33, 0xC2, 0x86, 0xC4]),
            "green comes first"
        );
        assert_eq!(
            MasteringScreen::from_fixed_point(&SCREEN.to_fixed_point()),
            Some(SCREEN)
        );
        let (points, luminances) = SCREEN.to_real();
        assert_eq!(MasteringScreen::from_real(points, luminances), Some(SCREEN));
    }

    #[test]
    fn nothing_is_made_of_nothing() {
        assert_eq!(MasteringScreen::from_bytes(&[0; 24]), None);
        assert_eq!(MasteringScreen::from_bytes(&SCREEN.to_bytes()[1..]), None);
        assert_eq!(MasteringScreen::from_real([[f64::NAN; 2]; 4], [f64::NAN; 2]), None);
        assert_eq!(ContentLight::from_bytes(&[0; 4]), None);
        let light = ContentLight::new(1000, 400);
        assert_eq!(
            light.and_then(|light| ContentLight::from_bytes(&light.to_bytes())),
            light
        );
    }
}
