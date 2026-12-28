//! Blocks and how they are written (section 5.11 of the specification).

use std::sync::Arc;

use super::{
    candidates::Candidates,
    cdf::CdfContext,
    coef::{self, NO_LEVELS, edge_contexts, remembered},
    grid::{Cell, Grid, NO_REFERENCE, SUPERBLOCK},
    intra::{self, FROM_LUMA, MODES, is_directional},
    motion::Vector,
    palette::{self, Palette},
    shape::Shape,
    symbols::Sink,
    transform::TransformType,
};

/// Where a vector comes from.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Source {
    Nearest,
    Near,
    Still,
    New,
}

#[derive(Clone, Copy, Debug)]
pub struct InterMode {
    pub refs: [u8; 2],
    pub vectors: [Vector; 2],
    pub sources: [Source; 2],
    /// Which of the candidates.
    pub place: u8,
    pub filter: u8,
}

impl InterMode {
    pub const fn is_compound(&self) -> bool {
        self.refs[1] != NO_REFERENCE
    }

    pub fn sources(&self) -> &[Source] {
        &self.sources[..=usize::from(self.is_compound())]
    }

    fn is_still(&self) -> bool {
        self.sources().iter().all(|&source| source == Source::Still)
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct IntraMode {
    pub mode: u8,
    pub turn: i8,
    pub chroma: u8,
    pub chroma_turn: i8,
    /// Eighths of the shape of luma for both planes, when `chroma` is `FROM_LUMA`.
    pub alphas: [i8; 2],
}

#[derive(Clone, Copy, Debug)]
pub enum Mode {
    Intra(IntraMode),
    Inter(InterMode),
}

/// A block of coefficients.
#[derive(Clone, Copy, Debug)]
pub struct Unit {
    pub kind: TransformType,
    pub count: usize,
}

#[derive(Clone, Debug)]
pub struct Leaf {
    pub x: usize,
    pub y: usize,
    pub shape: Shape,
    pub mode: Mode,
    /// Of an intra block with the mode `DC`, in place of the prediction of luma.
    pub palette: Option<Arc<Palette>>,
    /// The transforms of the luma are smaller than the block.
    pub is_divided: bool,
    /// Those of the luma, then one for each other plane; none when nothing is coded.
    pub units: Vec<Unit>,
    /// Of all units, each in the order of its scan.
    pub levels: Vec<i16>,
}

pub enum Tree {
    Leaf(Leaf),
    Parts(Partition, Vec<Self>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Partition {
    None = 0,
    Rows = 1,
    Columns = 2,
    Split = 3,
}

impl Leaf {
    pub fn is_skipped(&self) -> bool {
        self.units.is_empty()
    }

    pub const fn is_intra(&self) -> bool {
        matches!(self.mode, Mode::Intra(_))
    }

    pub fn transform(&self) -> Shape {
        if self.is_divided {
            self.shape.divided()
        } else {
            self.shape
        }
    }

    /// The cell of all units, but for what is kept of coefficients.
    fn cell(&self) -> Cell {
        let cell = Cell {
            shape: self.shape,
            transform: self.transform(),
            is_skipped: self.is_skipped(),
            ..Cell::default()
        };
        match self.mode {
            Mode::Intra(mode) => Cell {
                mode: mode.mode,
                palette: self.palette.as_ref().map(|palette| palette.colors).unwrap_or_default(),
                ..cell
            },
            Mode::Inter(mode) => Cell {
                refs: mode.refs,
                vectors: mode.vectors,
                is_new: mode.sources().contains(&Source::New),
                filter: if mode.is_still() { 0 } else { mode.filter },
                ..cell
            },
        }
    }

    /// The units with their planes, places inside the block, shapes and levels.
    pub fn parts(&self) -> impl Iterator<Item = Part<'_>> {
        let transform = self.transform();
        let luma = self.shape.tiles(transform).map(move |place| (0, place, transform));
        let chroma = [1, 2].map(|plane| (plane, (0, 0), self.shape.chroma()));
        let mut rest = &self.levels[..];
        luma.chain(chroma)
            .zip(&self.units)
            .map(move |((plane, place, shape), unit)| {
                let (levels, behind) = rest.split_at(unit.count);
                rest = behind;
                Part {
                    plane,
                    place,
                    shape,
                    kind: unit.kind,
                    levels,
                }
            })
    }

    pub fn coefficients(&self, plane: usize, shape: Shape, (skip, sign): (u8, u8)) -> coef::Block {
        coef::Block {
            shape,
            is_chroma: plane > 0,
            is_inter: !self.is_intra(),
            mode: match self.mode {
                Mode::Intra(mode) => mode.mode,
                Mode::Inter(_) => 0,
            },
            skip_context: skip,
            sign_context: sign,
        }
    }
}

pub struct Part<'a> {
    pub plane: usize,
    /// In units of 4x4 samples of the plane.
    pub place: (usize, usize),
    pub shape: Shape,
    pub kind: TransformType,
    pub levels: &'a [i16],
}

/// What is kept of the coefficients along the edges of a block, for one plane.
#[derive(Clone, Copy)]
pub struct Edges {
    above: [u8; SUPERBLOCK],
    left: [u8; SUPERBLOCK],
    plane: usize,
}

impl Edges {
    pub fn new(grid: &Grid, x: usize, y: usize, shape: Shape, plane: usize) -> Self {
        let shift = usize::from(plane > 0);
        let kept = |cell: Option<&Cell>| cell.map_or(NO_LEVELS, |cell| cell.kept[plane]);
        let mut edges = Self {
            above: [NO_LEVELS; SUPERBLOCK],
            left: [NO_LEVELS; SUPERBLOCK],
            plane,
        };
        for (index, to) in edges.above[..shape.columns()].iter_mut().enumerate() {
            *to = kept(grid.above(x + (index << shift), y));
        }
        for (index, to) in edges.left[..shape.rows()].iter_mut().enumerate() {
            *to = kept(grid.left(x, y + (index << shift)));
        }
        edges
    }

    pub fn contexts(&self, (x, y): (usize, usize), shape: Shape, is_whole: bool) -> (u8, u8) {
        let (above, left) = (&self.above[x..x + shape.columns()], &self.left[y..y + shape.rows()]);
        edge_contexts(above, left, self.plane > 0, is_whole)
    }

    pub fn remember(&mut self, (x, y): (usize, usize), shape: Shape, kept: u8) {
        self.above[x..x + shape.columns()].fill(kept);
        self.left[y..y + shape.rows()].fill(kept);
    }
}

/// Fills the cells of a block.
pub fn put(grid: &mut Grid, leaf: &Leaf) {
    let cell = leaf.cell();
    for y in leaf.y..leaf.y + leaf.shape.rows() {
        grid.row(y, leaf.x, leaf.shape.columns()).fill(cell);
    }
    for part in leaf.parts() {
        let shift = usize::from(part.plane > 0);
        let kept = remembered(part.levels);
        let (x, y) = (leaf.x + part.place.0, leaf.y + part.place.1);
        for y in y..y + (part.shape.rows() << shift) {
            for cell in grid.row(y, x, part.shape.columns() << shift) {
                cell.kept[part.plane] = kept;
            }
        }
    }
}

/// What the header of the picture tells about all blocks.
#[derive(Clone, Copy)]
pub struct Rules {
    pub is_key: bool,
    pub has_compound: bool,
    /// Blocks may have palettes.
    pub has_palettes: bool,
}

const MODE_CONTEXTS: [u8; MODES as usize] = [0, 1, 2, 3, 4, 4, 4, 4, 3, 0, 1, 2, 0];
/// The largest side of blocks whose chroma can be predicted from luma, as a logarithm of units.
pub const MOST_FROM_LUMA: u8 = 3;

fn write_intra(sink: &mut impl Sink, cdf: &mut CdfContext, grid: &Grid, leaf: &Leaf, mode: IntraMode, rules: Rules) {
    let neighbours = grid.neighbours(leaf.x, leaf.y);
    let last = usize::from(MODES) - 1;
    if rules.is_key {
        let context = |cell: Option<&Cell>| usize::from(MODE_CONTEXTS[cell.map_or(0, |cell| usize::from(cell.mode))]);
        let cdf = &mut cdf.kfym[context(neighbours.above)][context(neighbours.left)];
        sink.symbol(cdf, last, usize::from(mode.mode));
    } else {
        let size = usize::from(leaf.shape.smaller().min(3));
        sink.symbol(&mut cdf.mi.y_mode[size], last, usize::from(mode.mode));
    }
    write_turn(sink, cdf, mode.mode, mode.turn);
    let has_from_luma = usize::from(leaf.shape.larger() <= MOST_FROM_LUMA);
    let chroma = &mut cdf.m.uv_mode[has_from_luma][usize::from(mode.mode)];
    sink.symbol(chroma, last + has_from_luma, usize::from(mode.chroma));
    if mode.chroma == FROM_LUMA {
        write_alphas(sink, cdf, mode.alphas);
    } else {
        write_turn(sink, cdf, mode.chroma, mode.chroma_turn);
    }
    if !rules.has_palettes {
        return;
    }
    let palette = leaf.palette.as_deref();
    if mode.mode == intra::DC {
        palette::write_palette(sink, cdf, grid, (leaf.x, leaf.y), leaf.shape, palette);
    }
    if mode.chroma == intra::DC {
        palette::write_no_chroma(sink, cdf, palette.is_some());
    }
    if let Some(palette) = palette {
        palette::write_map(sink, cdf, leaf.shape, palette);
    }
}

fn write_turn(sink: &mut impl Sink, cdf: &mut CdfContext, mode: u8, turn: i8) {
    if is_directional(mode) {
        let cdf = &mut cdf.m.angle_delta[usize::from(mode - intra::VERTICAL)];
        sink.symbol(cdf, 6, (turn + intra::MAX_TURN) as usize);
    }
}

pub fn write_alphas(sink: &mut impl Sink, cdf: &mut CdfContext, alphas: [i8; 2]) {
    let signs = alphas.map(|alpha| match alpha.signum() {
        0 => 0,
        -1 => 1,
        _ => 2_usize,
    });
    sink.symbol(&mut cdf.m.cfl_sign, 7, 3 * signs[0] + signs[1] - 1);
    for (index, alpha) in alphas.into_iter().enumerate().filter(|&(_, alpha)| alpha != 0) {
        let context = 3 * (signs[index] - 1) + signs[1 - index];
        sink.symbol(&mut cdf.m.cfl_alpha[context], 15, usize::from(alpha.unsigned_abs()) - 1);
    }
}

/// How deep the transforms of an intra block are divided.
fn write_depth(sink: &mut impl Sink, cdf: &mut CdfContext, grid: &Grid, leaf: &Leaf) {
    let (shape, neighbours) = (leaf.shape, grid.neighbours(leaf.x, leaf.y));
    let above = neighbours
        .above
        .is_some_and(|cell| cell.depth_shape().across >= shape.across);
    let left = neighbours
        .left
        .is_some_and(|cell| cell.depth_shape().down >= shape.down);
    let larger = usize::from(shape.larger());
    let cdf = &mut cdf.m.txsz[larger - 1][usize::from(above) + usize::from(left)];
    sink.symbol(cdf, larger.min(2), usize::from(leaf.is_divided));
}

const LARGEST: u8 = 4;

/// The division of the transforms of a block that is predicted from other pictures.
fn write_division(sink: &mut impl Sink, cdf: &mut CdfContext, grid: &Grid, leaf: &Leaf) {
    let small_above = |x: usize, part: Shape| {
        let above = grid.above(x, leaf.y);
        usize::from(above.is_some_and(|cell| cell.transform.across < part.across))
    };
    let small_left = |y: usize, part: Shape| {
        let left = grid.left(leaf.x, y);
        usize::from(left.is_some_and(|cell| cell.transform.down < part.down))
    };
    let shape = leaf.shape;
    let context = small_above(leaf.x, shape) + small_left(leaf.y, shape);
    let class = 2 * usize::from(LARGEST - shape.larger());
    sink.flag(&mut cdf.m.txpart[class][context], leaf.is_divided);
    if !leaf.is_divided || shape.larger() == 1 {
        return;
    }
    let part = shape.divided();
    for (x, y) in shape.tiles(part) {
        let mut context = 0;
        if y == 0 {
            context += small_above(leaf.x + x, part);
        }
        if x == 0 {
            context += small_left(leaf.y + y, part);
        }
        let class = 2 * usize::from(LARGEST - part.larger()) - 1;
        sink.flag(&mut cdf.m.txpart[class][context], false);
    }
}

/// Writes the numbers of the references, from 1 on.
fn write_references(sink: &mut impl Sink, cdf: &mut CdfContext, grid: &Grid, leaf: &Leaf, refs: [u8; 2], rules: Rules) {
    let neighbours = grid.neighbours(leaf.x, leaf.y);
    let uses = neighbours.uses();
    let cdf = &mut cdf.mi;
    let is_compound = refs[1] != NO_REFERENCE;
    if rules.has_compound {
        sink.flag(&mut cdf.comp[neighbours.compound()], is_compound);
    }
    let [first, second] = refs.map(usize::from);
    if !is_compound {
        let is_later = first > 4;
        sink.flag(&mut cdf.r#ref[0][uses.is_later()], is_later);
        if is_later {
            sink.flag(&mut cdf.r#ref[1][uses.last_of_later()], first == 7);
            if first < 7 {
                sink.flag(&mut cdf.r#ref[5][uses.pair(5)], first == 6);
            }
        } else {
            sink.flag(&mut cdf.r#ref[2][uses.second_half()], first > 2);
            let pair = if first > 2 { 3 } else { 1 };
            sink.flag(&mut cdf.r#ref[3 + pair / 2][uses.pair(pair)], first == pair + 1);
        }
        return;
    }
    let is_two_sided = second > 4;
    sink.flag(&mut cdf.comp_dir[neighbours.two_sided()], is_two_sided);
    if is_two_sided {
        sink.flag(&mut cdf.comp_fwd_ref[0][uses.second_half()], first > 2);
        let pair = if first > 2 { 3 } else { 1 };
        sink.flag(&mut cdf.comp_fwd_ref[1 + pair / 2][uses.pair(pair)], first == pair + 1);
        sink.flag(&mut cdf.comp_bwd_ref[0][uses.last_of_later()], second == 7);
        if second < 7 {
            sink.flag(&mut cdf.comp_bwd_ref[1][uses.pair(5)], second == 6);
        }
    } else {
        // the first one is the last picture
        sink.flag(&mut cdf.comp_uni_ref[0][uses.is_later()], false);
        sink.flag(&mut cdf.comp_uni_ref[1][uses.one_sided()], second > 2);
        if second > 2 {
            sink.flag(&mut cdf.comp_uni_ref[2][uses.pair(3)], second == 4);
        }
    }
}

/// Goes on to a later candidate step by step.
fn write_place(sink: &mut impl Sink, cdf: &mut CdfContext, known: &Candidates, first: usize, place: usize) {
    for step in first..first + 2 {
        if known.count <= step + 1 {
            break;
        }
        sink.flag(&mut cdf.mi.drl_bit[known.further(step)], place > step);
        if place == step {
            break;
        }
    }
}

/// The number of a pair of sources.
const fn pair_symbol(sources: [Source; 2]) -> usize {
    use Source::{Near, Nearest, New, Still};
    match sources {
        [Near, Near] => 1,
        [Nearest, New] => 2,
        [New, Nearest] => 3,
        [Near, New] => 4,
        [New, Near] => 5,
        [Still, Still] => 6,
        [New, New] => 7,
        _ => 0,
    }
}

fn write_vectors(sink: &mut impl Sink, cdf: &mut CdfContext, known: &Candidates, mode: &InterMode) {
    let place = usize::from(mode.place);
    let is_near;
    if mode.is_compound() {
        let symbol = pair_symbol(mode.sources);
        sink.symbol(&mut cdf.mi.comp_inter_mode[known.compound], 7, symbol);
        is_near = mode.sources.contains(&Source::Near);
        if mode.sources == [Source::New; 2] {
            write_place(sink, cdf, known, 0, place);
        }
    } else {
        let source = mode.sources[0];
        is_near = source == Source::Near;
        sink.flag(&mut cdf.mi.newmv_mode[known.is_new], source != Source::New);
        if source == Source::New {
            write_place(sink, cdf, known, 0, place);
        } else {
            sink.flag(&mut cdf.mi.globalmv_mode[0], source != Source::Still);
            if source != Source::Still {
                sink.flag(&mut cdf.mi.refmv_mode[known.is_near], is_near);
            }
        }
    }
    if is_near {
        write_place(sink, cdf, known, 1, place);
    }
    for (index, _) in mode
        .sources()
        .iter()
        .enumerate()
        .filter(|&(_, &source)| source == Source::New)
    {
        write_difference(sink, cdf, mode.vectors[index].minus(known.list[place].vectors[index]));
    }
}

/// Vectors are coded in quarters of a sample.
pub fn write_difference(sink: &mut impl Sink, cdf: &mut CdfContext, difference: Vector) {
    let joint = 2 * usize::from(difference.y != 0) + usize::from(difference.x != 0);
    sink.symbol(&mut cdf.mv.joint, 3, joint);
    for (part, cdf) in [difference.y, difference.x].into_iter().zip(&mut cdf.mv.comp) {
        if part == 0 {
            continue;
        }
        sink.flag(&mut cdf.sign, part < 0);
        let magnitude = part.unsigned_abs() - 1;
        let (whole, quarters) = (magnitude >> 3, ((magnitude >> 1) & 3) as usize);
        let class = if whole < 2 { 0 } else { whole.ilog2() as usize };
        sink.symbol(&mut cdf.classes, 10, class);
        if class == 0 {
            sink.flag(&mut cdf.class_0, whole == 1);
            sink.symbol(&mut cdf.class_0_fp[whole as usize], 3, quarters);
        } else {
            for (bit, cdf) in cdf.class_n[..class].iter_mut().enumerate() {
                sink.flag(cdf, (whole >> bit) & 1 != 0);
            }
            sink.symbol(&mut cdf.class_n_fp, 3, quarters);
        }
    }
}

/// Writes what precedes the coefficients. `known` are the candidates for the references of a block that has some.
pub fn write_mode(
    sink: &mut impl Sink,
    cdf: &mut CdfContext,
    grid: &Grid,
    leaf: &Leaf,
    known: Option<&Candidates>,
    rules: Rules,
) {
    let neighbours = grid.neighbours(leaf.x, leaf.y);
    if !rules.is_key {
        sink.flag(&mut cdf.mi.intra[neighbours.intra()], !leaf.is_intra());
    }
    match (&leaf.mode, known) {
        (Mode::Inter(mode), Some(known)) => {
            write_references(sink, cdf, grid, leaf, mode.refs, rules);
            write_vectors(sink, cdf, known, mode);
            if !mode.is_still() {
                let context = neighbours.filter(mode.refs);
                sink.symbol(&mut cdf.mi.filter[0][context], 2, usize::from(mode.filter));
            }
        }
        (Mode::Intra(mode), _) => write_intra(sink, cdf, grid, leaf, *mode, rules),
        (Mode::Inter(_), None) => {}
    }
}

pub fn write_skip(sink: &mut impl Sink, cdf: &mut CdfContext, grid: &Grid, leaf: &Leaf) {
    let context = grid.neighbours(leaf.x, leaf.y).skipped();
    sink.flag(&mut cdf.m.skip[context], leaf.is_skipped());
}

pub fn write_transforms(sink: &mut impl Sink, cdf: &mut CdfContext, grid: &Grid, leaf: &Leaf) {
    if leaf.is_intra() {
        write_depth(sink, cdf, grid, leaf);
    } else if !leaf.is_skipped() {
        write_division(sink, cdf, grid, leaf);
    }
}

pub fn write_coefficients(sink: &mut impl Sink, cdf: &mut CdfContext, grid: &Grid, leaf: &Leaf) {
    let mut edges: [Edges; 3] = std::array::from_fn(|plane| {
        let shape = if plane > 0 { leaf.shape.chroma() } else { leaf.shape };
        Edges::new(grid, leaf.x, leaf.y, shape, plane)
    });
    for part in leaf.parts() {
        let edges = &mut edges[part.plane];
        let contexts = edges.contexts(part.place, part.shape, part.plane > 0 || !leaf.is_divided);
        let block = leaf.coefficients(part.plane, part.shape, contexts);
        coef::write_block(sink, cdf, block, part.kind, part.levels);
        edges.remember(part.place, part.shape, remembered(part.levels));
    }
}

/// Logarithm of the units along the sides of the largest and of the smallest blocks.
pub const LARGEST_SIDE: u8 = 4;
pub const SMALLEST_SIDE: u8 = 1;

/// Writes how a square of blocks is divided. `fits` tells whether its lower and its right half begin inside of the picture.
pub fn write_partition(
    sink: &mut impl Sink,
    cdf: &mut CdfContext,
    grid: &Grid,
    (x, y, side): (usize, usize, u8),
    partition: Partition,
) {
    let half = 1 << (side - 1);
    let neighbours = grid.neighbours(x, y);
    let above = neighbours.above.is_some_and(|cell| cell.shape.across < side);
    let left = neighbours.left.is_some_and(|cell| cell.shape.down < side);
    let level = usize::from(LARGEST_SIDE - side) + 1;
    let cdf = &mut cdf.m.partition[level][usize::from(above) + 2 * usize::from(left)];
    let is_smallest = side == SMALLEST_SIDE;
    match (x + half < grid.columns, y + half < grid.rows) {
        (true, true) => sink.symbol(cdf, if is_smallest { 3 } else { 9 }, partition as usize),
        (false, false) => {}
        (has_columns, _) => {
            // the partitions that divide the other direction are summed up
            let parts = match (has_columns, is_smallest) {
                (true, false) => 0b10_1101_1100,
                (false, false) => 0b01_0111_1010,
                (true, true) => 0b1100,
                (false, true) => 0b1010,
            };
            sink.one_of(
                cdf,
                if is_smallest { 3 } else { 9 },
                parts,
                partition == Partition::Split,
            );
        }
    }
}
