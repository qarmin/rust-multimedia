//! Slice headers, clause 7.3.3.

use std::sync::Arc;

use crate::decoders::{
    common::media::Chroma,
    h264::{
        bits::Fields,
        fault::{Fault, Result},
        parameters::{
            groups::SliceGroups,
            picture_set::{BidirectionalWeights, MAX_PICTURE_SET_ID, PictureSet},
            sequence::{OrderCount, Sequence},
        },
    },
};

const MAX_CHANGES: usize = 66;
const MAX_FRAME_REFERENCES: u32 = 16;
const MAX_FIELD_REFERENCES: u32 = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SliceKind {
    P,
    B,
    I,
    /// P with transformed prediction, to switch between streams.
    SwitchingP,
    /// I that comes out the same as a slice of that kind.
    SwitchingI,
}

impl SliceKind {
    pub(crate) const fn is_intra(self) -> bool {
        matches!(self, Self::I | Self::SwitchingI)
    }

    pub(crate) const fn is_switching(self) -> bool {
        matches!(self, Self::SwitchingP | Self::SwitchingI)
    }

    /// The number of the first type of table 7-11, behind those that only slices of this kind have.
    pub(crate) const fn first_intra_type(self) -> u32 {
        match self {
            Self::P | Self::SwitchingP => 5,
            Self::B => 23,
            Self::SwitchingI => 1,
            Self::I => 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Parity {
    Top,
    Bottom,
}

impl Parity {
    pub(crate) const BOTH: [Self; 2] = [Self::Top, Self::Bottom];

    pub(crate) const fn of(is_bottom: bool) -> Self {
        if is_bottom { Self::Bottom } else { Self::Top }
    }

    pub(crate) const fn opposite(self) -> Self {
        match self {
            Self::Top => Self::Bottom,
            Self::Bottom => Self::Top,
        }
    }
}

/// `modification_of_pic_nums_idc` with its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ListChange {
    /// Difference of picture numbers, negative for idc 0.
    Short(i32),
    Long(u32),
}

/// `memory_management_control_operation` with its numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Marking {
    ForgetShort { difference: u32 },
    ForgetLong { number: u32 },
    MakeLong { difference: u32, index: u32 },
    LimitLong { count: u32 },
    ForgetAll,
    KeepAsLong { index: u32 },
}

/// `dec_ref_pic_marking`
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) enum Markings {
    #[default]
    SlidingWindow,
    Commands(Vec<Marking>),
    /// Of an IDR picture.
    Restart {
        is_long_term: bool,
    },
}

impl Markings {
    pub(crate) fn forgets_all(&self) -> bool {
        matches!(self, Self::Commands(commands) if commands.contains(&Marking::ForgetAll))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Weight {
    pub(crate) factor: i32,
    pub(crate) offset: i32,
}

/// `pred_weight_table`
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Weights {
    /// Binary logarithms of the denominators of luma and of chroma.
    pub(crate) shifts: [u32; 2],
    /// By list, reference and plane.
    pub(crate) lists: [Vec<[Weight; 3]>; 2],
}

/// Numbers that the slices of one picture share.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct OrderFields {
    pub(crate) lsb: u32,
    pub(crate) bottom_delta: i32,
    pub(crate) deltas: [i32; 2],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FilterEdges {
    All,
    None,
    /// Not those between slices.
    InsideSlice,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Filter {
    pub(crate) edges: FilterEdges,
    pub(crate) alpha_offset: i32,
    pub(crate) beta_offset: i32,
}

impl Filter {
    pub(crate) const NONE: Self = Self {
        edges: FilterEdges::None,
        alpha_offset: 0,
        beta_offset: 0,
    };
}

#[derive(Debug, Clone)]
pub(crate) struct SliceHeader {
    pub(crate) set: Arc<PictureSet>,
    pub(crate) first_macroblock: u32,
    pub(crate) kind: SliceKind,
    pub(crate) colour_plane: u32,
    pub(crate) frame_num: u32,
    pub(crate) field: Option<Parity>,
    /// `idr_pic_id` of an IDR picture.
    pub(crate) restart: Option<u32>,
    pub(crate) is_reference: bool,
    pub(crate) order: OrderFields,
    pub(crate) redundant: u32,
    pub(crate) direct_spatial: bool,
    /// Lengths of the lists.
    pub(crate) references: [u32; 2],
    pub(crate) changes: [Vec<ListChange>; 2],
    pub(crate) weights: Option<Weights>,
    pub(crate) markings: Markings,
    pub(crate) cabac_table: u32,
    pub(crate) quantiser: i32,
    pub(crate) switching_quantiser: i32,
    pub(crate) switches: bool,
    pub(crate) filter: Filter,
    pub(crate) group_cycle: u32,
}

impl SliceHeader {
    pub(crate) fn sequence(&self) -> &Arc<Sequence> {
        &self.set.sequence
    }

    /// Macroblocks choose between frame and field.
    pub(crate) fn is_adaptive(&self) -> bool {
        self.sequence().adaptive_fields && self.field.is_none()
    }

    /// Clause 7.4.1.2.4: whether a slice after `before` begins another picture.
    pub(crate) fn starts_picture(&self, before: &Self) -> bool {
        self.frame_num != before.frame_num
            || self.set.sequence != before.set.sequence
            || self.field != before.field
            || self.is_reference != before.is_reference
            || self.restart != before.restart
            || self.order != before.order
    }

    /// Reads the fields up to the slice data, where `fields` stays.
    pub(crate) fn parse(
        fields: &mut Fields<'_>,
        unit_header: u8,
        find_set: impl FnOnce(u32) -> Result<Arc<PictureSet>>,
    ) -> Result<Self> {
        const IDR_SLICE: u8 = 5;
        let is_idr = unit_header & 0x1F == IDR_SLICE;
        let is_reference = unit_header & 0x60 != 0;
        let first_macroblock = fields.unsigned()?;
        let kind = match fields.unsigned()? {
            0 | 5 => SliceKind::P,
            1 | 6 => SliceKind::B,
            2 | 7 => SliceKind::I,
            3 | 8 => SliceKind::SwitchingP,
            4 | 9 => SliceKind::SwitchingI,
            _ => return Err(Fault::Invalid("H.264 slice type")),
        };
        let id = fields.up_to(MAX_PICTURE_SET_ID, "H.264 slice: number of its picture parameter set")?;
        let set = find_set(id)?;
        if kind.is_switching() && (set.transform_8x8 || set.sequence.format.chroma != Chroma::Yuv420) {
            return Err(Fault::Unsupported("SP and SI slices outside of the Extended profile"));
        }
        let sequence = Arc::clone(&set.sequence);
        let colour_plane = if sequence.format.separate_planes {
            fields.bits(2)?
        } else {
            0
        };
        if colour_plane > 2 {
            return Err(Fault::Invalid("H.264 colour plane"));
        }
        let frame_num = fields.bits(sequence.frame_num_bits)?;
        let field = if !sequence.frames_only && fields.flag()? {
            Some(Parity::of(fields.flag()?))
        } else {
            None
        };
        const MAX_RESTART: u32 = 65_535;
        let restart = if is_idr {
            Some(fields.up_to(MAX_RESTART, "H.264 number of an IDR picture")?)
        } else {
            None
        };
        if is_idr && (frame_num != 0 || !kind.is_intra() || !is_reference) {
            return Err(Fault::Invalid("H.264 IDR picture"));
        }
        let order = read_order(fields, &set, field)?;
        const MAX_REDUNDANT: u32 = 127;
        let redundant = if set.has_redundant_slices {
            fields.up_to(MAX_REDUNDANT, "H.264 redundant picture")?
        } else {
            0
        };
        let direct_spatial = kind == SliceKind::B && fields.flag()?;
        let references = read_reference_counts(fields, kind, &set, field.is_some())?;
        let mut changes = [Vec::new(), Vec::new()];
        for (list, &count) in changes.iter_mut().zip(&references) {
            if count > 0 {
                *list = read_changes(fields)?;
            }
        }
        let is_weighted = match kind {
            SliceKind::P | SliceKind::SwitchingP => set.weights_predicted,
            SliceKind::B => set.bidirectional_weights == BidirectionalWeights::Explicit,
            SliceKind::I | SliceKind::SwitchingI => false,
        };
        let weights = if is_weighted {
            Some(read_weights(fields, &sequence, references)?)
        } else {
            None
        };
        let markings = if is_reference {
            read_markings(fields, is_idr)?
        } else {
            Markings::default()
        };
        let cabac_table = if set.uses_cabac && !kind.is_intra() {
            1 + fields.up_to(2, "H.264 table of contexts")?
        } else {
            0
        };
        const LARGEST_QUANTISER: i32 = 51;
        let lowest = -6 * (sequence.format.bit_depth as i32 - 8);
        let quantiser = set.quantiser.wrapping_add(fields.signed()?);
        if !(lowest..=LARGEST_QUANTISER).contains(&quantiser) {
            return Err(Fault::Invalid("H.264 quantiser of a slice"));
        }
        let switches = kind == SliceKind::SwitchingP && fields.flag()?;
        let switching_quantiser = if kind.is_switching() {
            set.switching_quantiser.wrapping_add(fields.signed()?)
        } else {
            0
        };
        if !(0..=LARGEST_QUANTISER).contains(&switching_quantiser) {
            return Err(Fault::Invalid("H.264 quantiser of a switching slice"));
        }
        let filter = read_filter(fields, set.controls_filter)?;
        let cycle_bits = set.groups.as_ref().map_or(0, SliceGroups::cycle_bits);
        Ok(Self {
            first_macroblock,
            kind,
            colour_plane,
            frame_num,
            field,
            restart,
            is_reference,
            order,
            redundant,
            direct_spatial,
            references,
            changes,
            weights,
            markings,
            cabac_table,
            quantiser,
            switching_quantiser,
            switches,
            filter,
            group_cycle: fields.bits(cycle_bits)?,
            set,
        })
    }
}

fn read_order(fields: &mut Fields<'_>, set: &PictureSet, field: Option<Parity>) -> Result<OrderFields> {
    let has_bottom = set.has_bottom_order && field.is_none();
    let mut order = OrderFields::default();
    match &set.sequence.order {
        OrderCount::Coded { bits } => {
            order.lsb = fields.bits(*bits)?;
            if has_bottom {
                order.bottom_delta = fields.signed()?;
            }
        }
        OrderCount::Expected(expected) if expected.has_deltas => {
            order.deltas[0] = fields.signed()?;
            if has_bottom {
                order.deltas[1] = fields.signed()?;
            }
        }
        _ => {}
    }
    Ok(order)
}

fn read_reference_counts(
    fields: &mut Fields<'_>,
    kind: SliceKind,
    set: &PictureSet,
    is_field: bool,
) -> Result<[u32; 2]> {
    let lists = match kind {
        SliceKind::P | SliceKind::SwitchingP => 1,
        SliceKind::B => 2,
        SliceKind::I | SliceKind::SwitchingI => return Ok([0; 2]),
    };
    let largest = if is_field {
        MAX_FIELD_REFERENCES
    } else {
        MAX_FRAME_REFERENCES
    };
    let mut counts = set.references;
    let is_overridden = fields.flag()?;
    for count in counts.iter_mut().take(lists) {
        if is_overridden {
            *count = 1 + fields.up_to(largest - 1, "H.264 length of a reference list")?;
        } else if *count > largest {
            return Err(Fault::Invalid("H.264 length of a reference list"));
        }
    }
    counts[lists..].fill(0);
    Ok(counts)
}

/// Clause 7.3.3.1, for one list.
fn read_changes(fields: &mut Fields<'_>) -> Result<Vec<ListChange>> {
    const WRONG: Fault = Fault::Invalid("H.264 change of a reference list");
    const MAX_DIFFERENCE: u32 = 1 << 17;
    let mut changes = Vec::new();
    if !fields.flag()? {
        return Ok(changes);
    }
    loop {
        let code = fields.unsigned()?;
        changes.push(match code {
            0 | 1 => {
                let difference = 1 + fields.up_to(MAX_DIFFERENCE, "H.264 change of a reference list")? as i32;
                ListChange::Short(if code == 0 { -difference } else { difference })
            }
            2 => ListChange::Long(fields.unsigned()?),
            3 => return Ok(changes),
            _ => return Err(WRONG),
        });
        if changes.len() > MAX_CHANGES {
            return Err(WRONG);
        }
    }
}

/// Clause 7.3.3.2.
fn read_weights(fields: &mut Fields<'_>, sequence: &Sequence, references: [u32; 2]) -> Result<Weights> {
    const MAX_SHIFT: u32 = 7;
    const WRONG: &str = "H.264 weight of a reference picture";
    let has_chroma = sequence.format.coded_chroma() != Chroma::Monochrome;
    let mut shifts = [fields.up_to(MAX_SHIFT, WRONG)?, 0];
    if has_chroma {
        shifts[1] = fields.up_to(MAX_SHIFT, WRONG)?;
    }
    let scale = 1 << (sequence.format.bit_depth - 8);
    let byte = |scale: i32, fields: &mut Fields<'_>| {
        let value = fields.signed()?;
        if i8::try_from(value).is_err() {
            return Err(Fault::Invalid(WRONG));
        }
        Ok(value * scale)
    };
    let mut lists = [Vec::new(), Vec::new()];
    for (list, &count) in lists.iter_mut().zip(&references) {
        for _ in 0..count {
            let none = |shift: u32| Weight {
                factor: 1 << shift,
                offset: 0,
            };
            let mut weights = [none(shifts[0]), none(shifts[1]), none(shifts[1])];
            let of_chroma = if has_chroma { 1..3 } else { 1..1 };
            for planes in [0..1, of_chroma].into_iter().filter(|planes| !planes.is_empty()) {
                if fields.flag()? {
                    for weight in &mut weights[planes] {
                        weight.factor = byte(1, fields)?;
                        weight.offset = byte(scale, fields)?;
                    }
                }
            }
            list.push(weights);
        }
    }
    Ok(Weights { shifts, lists })
}

/// Clause 7.3.3.3.
fn read_markings(fields: &mut Fields<'_>, is_idr: bool) -> Result<Markings> {
    if is_idr {
        let _drops_earlier_pictures = fields.flag()?;
        return Ok(Markings::Restart {
            is_long_term: fields.flag()?,
        });
    }
    if !fields.flag()? {
        return Ok(Markings::SlidingWindow);
    }
    let mut commands = Vec::new();
    while let Some(marking) = read_marking(fields)? {
        commands.push(marking);
        if commands.len() > MAX_CHANGES {
            return Err(Fault::Invalid("H.264 marking of a reference picture"));
        }
    }
    Ok(Markings::Commands(commands))
}

fn read_marking(fields: &mut Fields<'_>) -> Result<Option<Marking>> {
    const WRONG: &str = "H.264 marking of a reference picture";
    const MAX_DIFFERENCE: u32 = 1 << 17;
    Ok(Some(match fields.unsigned()? {
        0 => return Ok(None),
        1 => Marking::ForgetShort {
            difference: 1 + fields.up_to(MAX_DIFFERENCE, WRONG)?,
        },
        2 => Marking::ForgetLong {
            number: fields.up_to(MAX_FIELD_REFERENCES, WRONG)?,
        },
        3 => Marking::MakeLong {
            difference: 1 + fields.up_to(MAX_DIFFERENCE, WRONG)?,
            index: fields.up_to(MAX_FRAME_REFERENCES - 1, WRONG)?,
        },
        4 => Marking::LimitLong {
            count: fields.up_to(MAX_FRAME_REFERENCES, WRONG)?,
        },
        5 => Marking::ForgetAll,
        6 => Marking::KeepAsLong {
            index: fields.up_to(MAX_FRAME_REFERENCES - 1, WRONG)?,
        },
        _ => return Err(Fault::Invalid(WRONG)),
    }))
}

fn read_filter(fields: &mut Fields<'_>, is_controlled: bool) -> Result<Filter> {
    const MAX_OFFSET: i32 = 6;
    const WRONG: &str = "H.264 deblocking filter of a slice";
    let mut filter = Filter {
        edges: FilterEdges::All,
        alpha_offset: 0,
        beta_offset: 0,
    };
    if is_controlled {
        filter.edges = match fields.unsigned()? {
            0 => FilterEdges::All,
            1 => FilterEdges::None,
            2 => FilterEdges::InsideSlice,
            _ => return Err(Fault::Invalid(WRONG)),
        };
        if filter.edges != FilterEdges::None {
            filter.alpha_offset = 2 * fields.signed_up_to(MAX_OFFSET, WRONG)?;
            filter.beta_offset = 2 * fields.signed_up_to(MAX_OFFSET, WRONG)?;
        }
    }
    Ok(filter)
}
