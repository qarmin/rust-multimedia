//! Coefficients of one transform block, ITU-T H.265 clauses 7.3.8.11 and 9.3.4.2.3 to 9.3.4.2.7.

use crate::decoders::{
    common::with_avx2,
    hevc::{
        arithmetic::{ArithmeticDecoder, Contexts},
        context_tables::context,
        fault::{Fault, Outcome},
        format::Level,
        residual_block::Direction,
        scan::{DIAGONAL_4, HORIZONTAL_2, HORIZONTAL_4, VERTICAL_2, VERTICAL_4, diagonal},
        transform::{Extent, Precision},
    },
};

const GROUP_PLACES: usize = 16;
/// Coefficients of a group with a flag of their own for values above 1.
const MOST_FLAGS_ABOVE_1: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scan {
    Diagonal,
    Horizontal,
    Vertical,
}

/// How to scale coefficients, clause 8.6.3.
#[derive(Clone, Copy)]
pub struct Scaler<'a> {
    /// `levelScale` with the shift by the QP.
    pub factor: i64,
    /// Factors by place, all are 16 without them.
    pub matrix: Option<&'a [u8]>,
}

/// Tools of the stream that change the coding of coefficients.
#[derive(Clone, Copy)]
#[expect(clippy::struct_excessive_bools, reason = "independent flags of the format")]
pub struct ResidualTools {
    pub hides_signs: bool,
    pub implicit_rdpcm: bool,
    pub explicit_rdpcm: bool,
    pub single_skip_context: bool,
    pub persistent_rice: bool,
    pub aligned_bypass: bool,
    /// Largest block that may do without a transform, `None` when all have one.
    pub log2_largest_skipped: Option<u32>,
}

impl ResidualTools {
    /// Of streams without the range extensions.
    const USUAL: Self = Self {
        hides_signs: false,
        implicit_rdpcm: false,
        explicit_rdpcm: false,
        single_skip_context: false,
        persistent_rice: false,
        aligned_bypass: false,
        log2_largest_skipped: None,
    };

    const fn is_usual(&self) -> bool {
        !(self.implicit_rdpcm
            || self.explicit_rdpcm
            || self.single_skip_context
            || self.persistent_rice
            || self.aligned_bypass)
    }
}

/// The block to read.
#[derive(Clone, Copy)]
pub struct ResidualBlock<'a> {
    pub log2_side: usize,
    pub is_luma: bool,
    pub is_intra: bool,
    pub is_lossless: bool,
    pub scan: Scan,
    /// Along which an intra prediction runs straight.
    pub straight: Option<Direction>,
    pub scaler: Scaler<'a>,
    pub precision: Precision,
}

/// What was found next to the coefficients.
#[derive(Clone, Copy, Debug)]
pub struct ResidualKind {
    pub extent: Extent,
    pub skips_transform: bool,
    pub accumulates: Option<Direction>,
}

/// Table 9-50
const SIGNIFICANT_OF_4: [u8; GROUP_PLACES] = [0, 1, 4, 5, 2, 3, 4, 5, 6, 6, 8, 8, 7, 7, 8, 8];

/// Formulas 9-45 to 9-48, by the coded groups to the right (1) and below (2).
const SIGNIFICANT_OF_GROUP: [[u8; GROUP_PLACES]; 4] = {
    let mut table = [[0; GROUP_PLACES]; 4];
    let mut place = 0;
    while place < GROUP_PLACES {
        let (x, y) = (place % 4, place / 4);
        table[0][place] = if x + y == 0 {
            2
        } else if x + y < 3 {
            1
        } else {
            0
        };
        table[1][place] = 2_usize.saturating_sub(y) as u8;
        table[2][place] = 2_usize.saturating_sub(x) as u8;
        table[3][place] = 2;
        place += 1;
    }
    table
};

const CHROMA_SIGNIFICANT: usize = context::SIGNIFICANT + 27;
/// Contexts for blocks without a transform, one for luma and one for chroma.
const SKIPPED_SIGNIFICANT: usize = context::SIGNIFICANT + 42;

type Detached<'a, 'c> = ArithmeticDecoder<'a, &'c mut Contexts>;

/// Reads a block and writes its scaled coefficients to `levels`, which has to be zero.
pub fn parse_residual<L: Level>(
    decoder: &mut ArithmeticDecoder<'_>,
    tools: &ResidualTools,
    block: &ResidualBlock<'_>,
    levels: &mut [L],
) -> Outcome<ResidualKind> {
    with_avx2!(parse::<L: Level>(
        decoder: &mut ArithmeticDecoder<'_>,
        tools: &ResidualTools,
        block: &ResidualBlock<'_>,
        levels: &mut [L],
    ) -> Outcome<ResidualKind>)
}

#[inline(always)]
fn parse<L: Level>(
    decoder: &mut ArithmeticDecoder<'_>,
    tools: &ResidualTools,
    block: &ResidualBlock<'_>,
    levels: &mut [L],
) -> Outcome<ResidualKind> {
    let mut detached = decoder.detached();
    let kind =
        if tools.is_usual() && !block.is_lossless && block.scaler.matrix.is_none() && !block.precision.is_extended {
            // the same with what is known written down, so that the compiler leaves out all the rest
            let tools = ResidualTools {
                hides_signs: tools.hides_signs,
                log2_largest_skipped: tools.log2_largest_skipped,
                ..ResidualTools::USUAL
            };
            let block = ResidualBlock {
                is_lossless: false,
                scaler: Scaler {
                    matrix: None,
                    ..block.scaler
                },
                precision: Precision {
                    is_extended: false,
                    ..block.precision
                },
                ..*block
            };
            parse_detached(&mut detached, &tools, &block, levels)
        } else {
            parse_detached(&mut detached, tools, block, levels)
        };
    let progress = detached.progress();
    decoder.go_on(progress);
    kind
}

#[inline(always)]
fn parse_detached<L: Level>(
    decoder: &mut Detached<'_, '_>,
    tools: &ResidualTools,
    block: &ResidualBlock<'_>,
    levels: &mut [L],
) -> Outcome<ResidualKind> {
    let plane = usize::from(!block.is_luma);
    let log2_side = block.log2_side;
    let may_skip = tools
        .log2_largest_skipped
        .is_some_and(|largest| !block.is_lossless && log2_side <= largest as usize);
    let skips_transform = may_skip && decoder.bin(context::SKIP_TRANSFORM + plane);
    let has_no_transform = skips_transform || block.is_lossless;
    let is_explicit =
        !block.is_intra && tools.explicit_rdpcm && has_no_transform && decoder.bin(context::RDPCM + plane);
    let accumulates = if is_explicit {
        let is_vertical = decoder.bin(context::RDPCM_DIRECTION + plane);
        Some(if is_vertical {
            Direction::Vertical
        } else {
            Direction::Horizontal
        })
    } else {
        block
            .straight
            .filter(|_| block.is_intra && tools.implicit_rdpcm && has_no_transform)
    };
    let shows_all_signs = block.is_lossless || is_explicit || skips_transform && accumulates.is_some();

    let (last_x, last_y) = parse_last_place(decoder, block);
    let (group_scan, place_scan) = scans(block.scan, log2_side);
    let log2_groups = log2_side - 2;
    let last_group_place = ((last_y >> 2) << log2_groups | last_x >> 2) as u8;
    let last_place = ((last_y & 3) << 2 | last_x & 3) as u8;
    // both scans have every place exactly once
    let last_group = group_scan
        .iter()
        .position(|&place| place == last_group_place)
        .unwrap_or(0);
    let last_index = place_scan.iter().position(|&place| place == last_place).unwrap_or(0);

    let significance = Significance::new(block, has_no_transform && tools.single_skip_context);
    let shift = block.precision.depth + log2_side as u32 + 10 - block.precision.range_bits();
    let scaling = Scaling {
        scaler: Scaler {
            // the matrices are made for frequencies, only the smallest blocks use them without a transform as well
            matrix: block.scaler.matrix.filter(|_| !skips_transform || log2_side == 2),
            ..block.scaler
        },
        is_lossless: block.is_lossless,
        shift,
        round: 1 << (shift - 1),
        lowest: i64::from(block.precision.lowest()),
        highest: i64::from(block.precision.highest()),
    };
    // coded groups with one more column and row of zeros behind the block
    let mut coded_groups = [[false; 9]; 9];
    let mut extent = Extent { columns: 0, rows: 0 };
    let mut follows_flag_above_1 = false;
    let kind = 2 * usize::from(block.is_luma) + usize::from(has_no_transform);
    let rice_state = tools.persistent_rice.then_some(kind);
    let escape_limit = block.precision.is_extended.then(|| block.precision.range_bits());

    for group in (0..=last_group).rev() {
        let group_place = usize::from(group_scan[group]);
        let (group_x, group_y) = (group_place & ((1 << log2_groups) - 1), group_place >> log2_groups);
        let neighbours =
            usize::from(coded_groups[group_y][group_x + 1]) | usize::from(coded_groups[group_y + 1][group_x]) << 1;
        let is_inner = group < last_group && group > 0;
        if is_inner {
            let context = context::CODED_GROUP + 2 * plane + usize::from(neighbours > 0);
            if !decoder.bin(context) {
                continue;
            }
        }
        coded_groups[group_y][group_x] = true;

        // indices into the scan of all coefficients that are not zero, the last one first
        let mut found = [0_u8; GROUP_PLACES];
        let (mut count, mut index) = if group == last_group {
            (1, last_index)
        } else {
            (0, GROUP_PLACES)
        };
        if group == last_group {
            found[0] = last_index as u8;
        }
        let contexts = significance.of_group(group, neighbours);
        while index > 1 {
            index -= 1;
            let is_set = decoder.bin(contexts.of(place_scan[index]));
            found[count & 15] = index as u8;
            count += usize::from(is_set);
        }
        if index > 0 {
            // the first one is known to be there when a coded group had no other
            let is_set = if is_inner && count == 0 {
                true
            } else if group == 0 {
                decoder.bin(significance.first)
            } else {
                decoder.bin(contexts.of(0))
            };
            found[count & 15] = 0;
            count += usize::from(is_set);
        }
        if count == 0 {
            continue;
        }
        let found = &found[..count];
        extent.columns = extent.columns.max(4 * group_x + 4);
        extent.rows = extent.rows.max(4 * group_y + 4);

        let mut set = if group == 0 || !block.is_luma { 0 } else { 2 };
        set += usize::from(follows_flag_above_1);
        let mut values = [1_u32; GROUP_PLACES];
        let mut has_escapes = count > MOST_FLAGS_ABOVE_1;
        let mut first_above_1 = None;
        let mut run = 1;
        let base = context::ABOVE_1 + 16 * plane + 4 * set;
        for (index, value) in values[..count.min(MOST_FLAGS_ABOVE_1)].iter_mut().enumerate() {
            if decoder.bin(base + run) {
                *value = 2;
                run = 0;
                if first_above_1.is_none() {
                    first_above_1 = Some(index);
                } else {
                    has_escapes = true;
                }
            } else if run > 0 {
                run = (run + 1).min(3);
            }
        }
        follows_flag_above_1 = run == 0;
        if let Some(index) = first_above_1
            && decoder.bin(context::ABOVE_2 + 4 * plane + set)
        {
            values[index] = 3;
            has_escapes = true;
        }

        let hides_sign = tools.hides_signs && !shows_all_signs && found[0] - found[count - 1] > 3;
        if tools.aligned_bypass && has_escapes {
            decoder.align();
        }
        let shown_signs = (count - usize::from(hides_sign)) as u32;
        // the sign of the first coefficient in the highest bit
        let mut signs = decoder.bypass_bits(shown_signs) << (u32::BITS - shown_signs);

        let mut rice = rice_state.map_or(0, |kind| u32::from(decoder.contexts.rice[kind]) / 4);
        let mut is_first_escape = true;
        let mut sum = 0_u32;
        for (index, (&place, &value)) in found.iter().zip(&values).enumerate() {
            let largest_flagged = if index >= MOST_FLAGS_ABOVE_1 {
                1
            } else if first_above_1 == Some(index) {
                3
            } else {
                2
            };
            let mut magnitude = value;
            if value == largest_flagged {
                let more = parse_remaining(decoder, rice, escape_limit)?;
                magnitude = value.saturating_add(more);
                if let Some(kind) = rice_state
                    && is_first_escape
                {
                    adapt_rice(&mut decoder.contexts.rice[kind], more);
                }
                is_first_escape = false;
                if magnitude > 3 << rice && (rice < 4 || rice_state.is_some()) {
                    rice += 1;
                }
            }
            sum = sum.wrapping_add(magnitude);
            let mut is_negative = signs >> (u32::BITS - 1) != 0;
            signs <<= 1;
            if hides_sign && index == count - 1 {
                is_negative = sum % 2 == 1;
            }
            let level = if is_negative {
                -i64::from(magnitude)
            } else {
                i64::from(magnitude)
            };
            let inner = usize::from(place_scan[usize::from(place)]);
            let (x, y) = (4 * group_x + (inner & 3), 4 * group_y + (inner >> 2));
            let place = y << log2_side | x;
            levels[place] = scaling.scale(level, place);
        }
        decoder.check()?;
    }
    if last_group == 0 && last_index == 0 {
        // the transform of the first coefficient alone is the same everywhere
        extent = Extent { columns: 1, rows: 1 };
    }
    Ok(ResidualKind {
        extent,
        skips_transform,
        accumulates,
    })
}

struct Scaling<'a> {
    scaler: Scaler<'a>,
    is_lossless: bool,
    shift: u32,
    round: i64,
    lowest: i64,
    highest: i64,
}

impl Scaling<'_> {
    /// Formula 8-309
    #[inline(always)]
    fn scale<L: Level>(&self, level: i64, place: usize) -> L {
        const FLAT: i64 = 16;
        if self.is_lossless {
            return L::saturate(level);
        }
        let level = level.clamp(self.lowest, self.highest);
        let entry = self.scaler.matrix.map_or(FLAT, |matrix| i64::from(matrix[place]));
        let value = (level * entry * self.scaler.factor + self.round) >> self.shift;
        L::new(value.clamp(self.lowest, self.highest) as i32)
    }
}

/// Contexts of the flags that tell which coefficients are not zero.
struct Significance {
    /// For the coefficient of the lowest frequency.
    first: usize,
    /// Added to the values of the tables.
    base: usize,
    /// Added for luma groups behind the first one.
    inner: usize,
    table: SignificanceTable,
}

#[derive(Clone, Copy)]
enum SignificanceTable {
    Single,
    Small,
    Groups,
}

#[derive(Clone, Copy)]
struct GroupSignificance {
    base: usize,
    table: &'static [u8; GROUP_PLACES],
}

impl Significance {
    fn new(block: &ResidualBlock<'_>, has_single_context: bool) -> Self {
        let start = if block.is_luma {
            context::SIGNIFICANT
        } else {
            CHROMA_SIGNIFICANT
        };
        if has_single_context {
            let context = SKIPPED_SIGNIFICANT + usize::from(!block.is_luma);
            return Self {
                first: context,
                base: context,
                inner: 0,
                table: SignificanceTable::Single,
            };
        }
        let (table, offset) = match (block.log2_side, block.is_luma) {
            (2, _) => (SignificanceTable::Small, 0),
            (3, true) if block.scan == Scan::Diagonal => (SignificanceTable::Groups, 9),
            (3, true) => (SignificanceTable::Groups, 15),
            (_, true) => (SignificanceTable::Groups, 21),
            (3, false) => (SignificanceTable::Groups, 9),
            (_, false) => (SignificanceTable::Groups, 12),
        };
        Self {
            first: start,
            base: start + offset,
            inner: if block.is_luma && block.log2_side > 2 { 3 } else { 0 },
            table,
        }
    }

    #[inline]
    const fn of_group(&self, group: usize, neighbours: usize) -> GroupSignificance {
        const ZEROS: &[u8; GROUP_PLACES] = &[0; GROUP_PLACES];
        GroupSignificance {
            base: self.base + if group > 0 { self.inner } else { 0 },
            table: match self.table {
                SignificanceTable::Single => ZEROS,
                SignificanceTable::Small => &SIGNIFICANT_OF_4,
                SignificanceTable::Groups => &SIGNIFICANT_OF_GROUP[neighbours],
            },
        }
    }
}

impl GroupSignificance {
    #[inline(always)]
    fn of(self, place: u8) -> usize {
        self.base + usize::from(self.table[usize::from(place & 15)])
    }
}

/// Orders of the groups and of the places in a group, clause 7.4.9.11.
fn scans(scan: Scan, log2_side: usize) -> (&'static [u8], &'static [u8; GROUP_PLACES]) {
    match (scan, log2_side) {
        (Scan::Diagonal, _) => (diagonal(log2_side - 2), &DIAGONAL_4),
        (_, 2) => (
            diagonal(0),
            if scan == Scan::Horizontal {
                &HORIZONTAL_4
            } else {
                &VERTICAL_4
            },
        ),
        (Scan::Horizontal, _) => (&HORIZONTAL_2, &HORIZONTAL_4),
        (Scan::Vertical, _) => (&VERTICAL_2, &VERTICAL_4),
    }
}

/// Column and row of the last coefficient in the order of the scan.
#[inline(always)]
fn parse_last_place(decoder: &mut Detached<'_, '_>, block: &ResidualBlock<'_>) -> (usize, usize) {
    let log2_side = block.log2_side;
    let (offset, shift) = if block.is_luma {
        (3 * (log2_side - 2) + ((log2_side - 1) >> 2), (log2_side + 1) >> 2)
    } else {
        (15, log2_side - 2)
    };
    let mut places = [0; 2];
    for (prefix, base) in places.iter_mut().zip([context::LAST_X, context::LAST_Y]) {
        let most = 2 * log2_side - 1;
        while *prefix < most && decoder.bin(base + offset + (*prefix >> shift)) {
            *prefix += 1;
        }
    }
    for place in &mut places {
        if *place > 3 {
            let bits = (*place >> 1) - 1;
            *place = ((2 + (*place & 1)) << bits) + decoder.bypass_bits(bits as u32) as usize;
        }
    }
    let [x, y] = places;
    if block.scan == Scan::Vertical { (y, x) } else { (x, y) }
}

/// `coeff_abs_level_remaining`, clause 9.3.3.11.
#[inline(always)]
fn parse_remaining(decoder: &mut Detached<'_, '_>, rice: u32, escape_limit: Option<u32>) -> Outcome<u32> {
    const PREFIX_OF_RICE: u32 = 4;
    const LONGEST: u32 = 32;
    let mut prefix = 0;
    while prefix < PREFIX_OF_RICE && decoder.bypass() {
        prefix += 1;
    }
    if prefix < PREFIX_OF_RICE {
        return Ok((prefix << rice) + decoder.bypass_bits(rice));
    }
    let base = PREFIX_OF_RICE << rice;
    let order = rice + 1;
    let mut extension = 0;
    let suffix = if let Some(range_bits) = escape_limit {
        let most = 28 - range_bits;
        while extension < most && decoder.bypass() {
            extension += 1;
        }
        let bits = if extension == most {
            range_bits
        } else {
            extension + order
        };
        decoder.bypass_bits(bits)
    } else {
        while decoder.bypass() {
            extension += 1;
            if extension + order > LONGEST {
                return Err(Fault::Invalid("HEVC coefficient"));
            }
        }
        decoder.bypass_bits(extension + order)
    };
    let skipped = ((1_u64 << extension) - 1) << order;
    u32::try_from(u64::from(base) + skipped + u64::from(suffix)).map_err(|_| Fault::Invalid("HEVC coefficient"))
}

/// Formula 9-23
const fn adapt_rice(state: &mut u8, remaining: u32) {
    let rice = *state as u32 / 4;
    if remaining >= 3 << rice {
        *state += 1;
    } else if 2 * remaining < 1 << rice && *state > 0 {
        *state -= 1;
    }
}
