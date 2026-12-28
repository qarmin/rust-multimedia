//! Types of NAL units, table 7-1.

const TYPE_MASK: u8 = 0x1F;
const FORBIDDEN_BIT: u8 = 0x80;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum UnitType {
    Slice,
    /// Of a slice in partitions: everything but its coefficients.
    SliceHeaders,
    /// The coefficients of its intra macroblocks.
    IntraCoefficients,
    /// Those of its inter macroblocks.
    InterCoefficients,
    IdrSlice,
    /// Supplemental enhancement information.
    Message,
    SequenceSet,
    PictureSet,
    Delimiter,
    /// Of a sequence or of the stream.
    End,
    Filler,
    /// Of the further layers or views of scalable and multiview video.
    SubsetSequenceSet,
    /// Extensions of parameter sets.
    Extension,
    /// Auxiliary pictures and slices of scalable and multiview video.
    OtherSlice,
    Unknown,
}

pub(crate) const fn unit_type(header: u8) -> UnitType {
    if header & FORBIDDEN_BIT != 0 {
        return UnitType::Unknown;
    }
    match header & TYPE_MASK {
        1 => UnitType::Slice,
        2 => UnitType::SliceHeaders,
        3 => UnitType::IntraCoefficients,
        4 => UnitType::InterCoefficients,
        5 => UnitType::IdrSlice,
        6 => UnitType::Message,
        7 => UnitType::SequenceSet,
        8 => UnitType::PictureSet,
        9 => UnitType::Delimiter,
        10 | 11 => UnitType::End,
        12 => UnitType::Filler,
        13 | 14 => UnitType::Extension,
        15 => UnitType::SubsetSequenceSet,
        19..=21 => UnitType::OtherSlice,
        _ => UnitType::Unknown,
    }
}

pub(crate) const fn has_forbidden_bit(header: u8) -> bool {
    header & FORBIDDEN_BIT != 0
}
