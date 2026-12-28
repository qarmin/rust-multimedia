//! The part of the header that both fields of a frame share: sections 7.1.1 and 9.1.1 of the standard.

use super::header::{Parsed, Sequence, Tools, malformed};
use crate::decoders::common::blocks::bits::BitReader;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Intra,
    Predicted,
    Bidirectional,
    /// Intra, but never a reference.
    BidirectionalIntra,
}

impl Kind {
    pub(super) const fn is_reference(self) -> bool {
        matches!(self, Self::Intra | Self::Predicted)
    }

    pub(super) const fn is_intra(self) -> bool {
        matches!(self, Self::Intra | Self::BidirectionalIntra)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Coding {
    Progressive,
    InterlacedFrame,
    /// Two pictures of half the height.
    Fields,
}

/// What comes before the settings of a picture or its first field.
#[derive(Debug, Clone)]
pub(super) struct FrameHeader {
    pub(super) coding: Coding,
    /// Of both fields; frames use the first. `None` repeats the last reference.
    pub(super) kinds: Option<[Kind; 2]>,
    pub(super) bottom_first: bool,
    /// Only the advanced profile tells it.
    pub(super) rounds_down: Option<bool>,
    pub(super) range_reduced: bool,
    pub(super) fraction: Fraction,
    /// Frames between this one and its reference.
    pub(super) reference_distance: u32,
}

/// Place of a bidirectional picture between its references.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Fraction {
    numerator: i32,
    denominator: usize,
}

impl Fraction {
    /// 256 by the denominator as the format rounds it.
    const RECIPROCALS: [i32; 9] = [256, 256, 128, 85, 64, 51, 43, 37, 32];

    /// Part of a vector between the references that points to the first of them, in 1/256.
    pub(super) const fn scale(self) -> i32 {
        self.numerator * Self::RECIPROCALS[self.denominator]
    }

    pub(super) const fn is_in_first_half(self) -> bool {
        self.numerator * 2 < self.denominator as i32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FractionCode {
    Known(Fraction),
    /// The picture is intra.
    Intra,
}

/// Distances of references longer than it are refused, as the format allows no longer ones.
const LONGEST_DISTANCE: u32 = 16;

/// Number of ones before a zero, up to `longest`.
pub(super) fn read_ones(bits: &mut BitReader<'_>, longest: u32) -> u32 {
    (0..longest).find(|_| !bits.flag()).unwrap_or(longest)
}

/// Number of zeros before a one, up to `longest`.
pub(super) fn read_zeros(bits: &mut BitReader<'_>, longest: u32) -> u32 {
    (0..longest).find(|_| bits.flag()).unwrap_or(longest)
}

fn read_fraction(bits: &mut BitReader<'_>) -> Parsed<FractionCode> {
    const SHORT: [(i32, usize); 7] = [(1, 2), (1, 3), (2, 3), (1, 4), (3, 4), (1, 5), (2, 5)];
    const LONG: [(i32, usize); 14] = [
        (3, 5),
        (4, 5),
        (1, 6),
        (5, 6),
        (1, 7),
        (2, 7),
        (3, 7),
        (4, 7),
        (5, 7),
        (6, 7),
        (1, 8),
        (3, 8),
        (5, 8),
        (7, 8),
    ];
    const INTRA: usize = 15;
    let short = SHORT.get(bits.read(3) as usize);
    let (numerator, denominator) = match short {
        Some(&fraction) => fraction,
        None => match bits.read(4) as usize {
            INTRA => return Ok(FractionCode::Intra),
            long => match LONG.get(long) {
                Some(&fraction) => fraction,
                None => return malformed("place of a VC-1 picture between its references"),
            },
        },
    };
    Ok(FractionCode::Known(Fraction { numerator, denominator }))
}

impl FrameHeader {
    /// Of the simple and main profile.
    pub(super) fn parse_short(bits: &mut BitReader<'_>, sequence: &Sequence, tools: &Tools) -> Parsed<Self> {
        if sequence.interpolation_flag {
            bits.skip(1);
        }
        bits.skip(2); // frame counter
        let range_reduced = tools.range_reduction && bits.flag();
        let mut fraction = Fraction::default();
        let kind = if bits.flag() {
            Kind::Predicted
        } else if !tools.bidirectional || bits.flag() {
            Kind::Intra
        } else {
            match read_fraction(bits)? {
                FractionCode::Known(known) => {
                    fraction = known;
                    Kind::Bidirectional
                }
                FractionCode::Intra => Kind::BidirectionalIntra,
            }
        };
        Ok(Self {
            coding: Coding::Progressive,
            kinds: Some([kind; 2]),
            bottom_first: false,
            rounds_down: None,
            range_reduced,
            fraction,
            reference_distance: 0,
        })
    }

    pub(super) fn parse_advanced(bits: &mut BitReader<'_>, sequence: &Sequence, tools: &Tools) -> Parsed<Self> {
        let presentation = sequence.presentation;
        let coding = match presentation.interlaced && bits.flag() {
            false => Coding::Progressive,
            true if bits.flag() => Coding::Fields,
            true => Coding::InterlacedFrame,
        };
        let kinds = if coding == Coding::Fields {
            Some(read_field_kinds(bits))
        } else {
            read_kind(bits)
        };
        if presentation.frame_counter && kinds.is_some() {
            bits.skip(8);
        }
        let mut bottom_first = false;
        // how often each frame or field is shown
        let mut windows = 1;
        if presentation.pulldown {
            if !presentation.interlaced || presentation.segmented {
                windows += bits.read(2);
            } else {
                bottom_first = !bits.flag();
                windows += 1 + u32::from(bits.flag());
            }
        } else if presentation.interlaced && !presentation.segmented {
            windows += 1;
        }
        if tools.pan_scan && bits.flag() {
            for _ in 0..windows {
                bits.skip(18 + 18);
                bits.skip(14 + 14);
            }
        }
        let mut header = Self {
            coding,
            kinds,
            bottom_first,
            rounds_down: Some(false),
            range_reduced: false,
            fraction: Fraction::default(),
            reference_distance: 0,
        };
        let Some([kind, second]) = kinds else {
            return Ok(header);
        };
        header.rounds_down = Some(bits.flag());
        if presentation.interlaced {
            bits.skip(1); // how chroma was made
        }
        let are_references = kind.is_reference() && second.is_reference();
        match coding {
            Coding::Progressive => {
                if sequence.interpolation_flag {
                    bits.skip(1);
                }
                if kind == Kind::Bidirectional {
                    header.read_fraction(bits)?;
                }
            }
            Coding::Fields if are_references => {
                if tools.reference_distance {
                    header.reference_distance = read_reference_distance(bits)?;
                }
            }
            Coding::Fields => header.read_fraction(bits)?,
            Coding::InterlacedFrame => {}
        }
        Ok(header)
    }

    pub(super) fn read_fraction(&mut self, bits: &mut BitReader<'_>) -> Parsed<()> {
        let FractionCode::Known(fraction) = read_fraction(bits)? else {
            return malformed("place of a VC-1 picture between its references");
        };
        self.fraction = fraction;
        Ok(())
    }
}

/// `None` for a picture that is skipped.
fn read_kind(bits: &mut BitReader<'_>) -> Option<[Kind; 2]> {
    let kind = match read_ones(bits, 4) {
        0 => Kind::Predicted,
        1 => Kind::Bidirectional,
        2 => Kind::Intra,
        3 => Kind::BidirectionalIntra,
        _ => return None,
    };
    Some([kind; 2])
}

fn read_field_kinds(bits: &mut BitReader<'_>) -> [Kind; 2] {
    let kinds = if bits.flag() {
        [Kind::Bidirectional, Kind::BidirectionalIntra]
    } else {
        [Kind::Intra, Kind::Predicted]
    };
    [(); 2].map(|()| kinds[usize::from(bits.flag())])
}

fn read_reference_distance(bits: &mut BitReader<'_>) -> Parsed<u32> {
    let short = bits.read(2);
    if short < 3 {
        return Ok(short);
    }
    let distance = short + read_ones(bits, LONGEST_DISTANCE);
    if distance > LONGEST_DISTANCE {
        return malformed("distance of a VC-1 reference");
    }
    Ok(distance)
}
