//! The coefficients of a video segment: SMPTE ST 314 clauses 5.5 and 5.6. Each block has a place of a fixed size, and what
//! does not fit goes on in the room that others have left, first in the same macroblock and then in the whole segment.

use crate::decoders::{
    common::float_transform::Block,
    dv::{
        codes::{Codes, LONGEST, Meaning},
        high::{self, Kind},
        layout::{DIF_BLOCK, SEGMENT},
        tables::{Mode, Scan, fields_to_frame, steps},
    },
};

/// Four of luma and four of chroma at most.
pub(crate) const BLOCKS: usize = 8;
const BLOCK_HEAD: u32 = 12;

/// Room for coefficients in a compressed macroblock.
#[derive(Debug, Clone, Copy)]
struct Room {
    /// In bytes from the start of its DIF block.
    start: usize,
    end: usize,
    /// The block that begins there; the others only take what is left over.
    block: Option<usize>,
}

const fn room(start: usize, end: usize, block: usize) -> Room {
    Room {
        start,
        end,
        block: Some(block),
    }
}

const fn spare_room(start: usize, end: usize) -> Room {
    Room {
        start,
        end,
        block: None,
    }
}

const SIX_BLOCKS: [Room; 6] = [
    room(4, 18, 0),
    room(18, 32, 1),
    room(32, 46, 2),
    room(46, 60, 3),
    room(60, 70, 4),
    room(70, 80, 5),
];
/// The spare ones begin behind an empty block of two bytes.
const FOUR_BLOCKS: [Room; 6] = [
    room(4, 18, 0),
    spare_room(20, 32),
    room(32, 46, 1),
    spare_room(48, 60),
    room(60, 70, 2),
    room(70, 80, 3),
];

/// Of high definition.
const EIGHT_BLOCKS: [Room; 8] = [
    room(4, 14, 0),
    room(14, 24, 1),
    room(24, 34, 2),
    room(34, 44, 3),
    room(44, 54, 4),
    room(54, 64, 5),
    room(64, 72, 6),
    room(72, 80, 7),
];
const LUMA_BLOCKS: usize = 4;

/// Which blocks a macroblock has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coding {
    FourBlocks,
    SixBlocks,
    EightBlocks(Kind),
}

impl Coding {
    const fn rooms(self) -> &'static [Room] {
        match self {
            Self::FourBlocks => &FOUR_BLOCKS,
            Self::SixBlocks => &SIX_BLOCKS,
            Self::EightBlocks(_) => &EIGHT_BLOCKS,
        }
    }

    pub(crate) const fn blocks(self) -> usize {
        match self {
            Self::FourBlocks => 4,
            Self::SixBlocks => 6,
            Self::EightBlocks(_) => 8,
        }
    }
}

/// Bits of a part of some bytes.
#[derive(Debug, Clone, Copy)]
struct Bits<'a> {
    data: &'a [u8],
    position: usize,
    end: usize,
}

impl Bits<'_> {
    const WINDOW: usize = 57;

    const fn left(&self) -> usize {
        self.end - self.position
    }

    /// The next bits from the highest one on, at least [`Self::WINDOW`], with anything in those behind the end.
    #[inline]
    fn window(&self) -> u64 {
        let start = self.position / 8;
        let bytes = self.data.get(start..).and_then(|rest| rest.first_chunk::<8>()).copied();
        let bytes = bytes.unwrap_or_else(|| {
            let mut bytes = [0; 8];
            let rest = self.data.get(start..).unwrap_or_default();
            bytes.iter_mut().zip(rest).for_each(|(to, &from)| *to = from);
            bytes
        });
        u64::from_be_bytes(bytes) << (self.position % 8)
    }
}

/// Collects what blocks have left over.
struct Spare {
    bytes: [u8; Self::MOST + 8],
    bits: usize,
}

impl Spare {
    const MOST: usize = SEGMENT * DIF_BLOCK;

    const fn new() -> Self {
        Self {
            bytes: [0; Self::MOST + 8],
            bits: 0,
        }
    }

    const fn clear(&mut self) {
        self.bits = 0;
    }

    fn add(&mut self, mut from: Bits<'_>) {
        while from.left() > 0 {
            let count = from.left().min(Bits::WINDOW);
            let taken = from.window() & !(u64::MAX >> count);
            let place = &mut self.bytes[self.bits / 8..][..8];
            // the bits behind the end may be old ones
            let used = self.bits % 8;
            let old = u64::from(place[0]) << 56 & !(u64::MAX >> used);
            place.copy_from_slice(&(old | taken >> used).to_be_bytes());
            self.bits += count;
            from.position += count;
        }
    }

    const fn bits(&self) -> Bits<'_> {
        Bits {
            data: &self.bytes,
            position: 0,
            end: self.bits,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    /// More codes follow.
    Open,
    Ended,
    Damaged,
}

/// Coefficients of a block, and how far they are read.
#[derive(Debug, Clone)]
pub(crate) struct CodedBlock {
    pub(crate) coefficients: Block,
    /// There is nothing but a mean.
    pub(crate) is_flat: bool,
    pub(crate) mode: Mode,
    /// Of high definition instead of that of the mode.
    scan: Option<&'static Scan>,
    steps: [f32; 4],
    /// Place of the last coefficient in the order of coding.
    index: usize,
    state: State,
    /// The beginning of a code that was cut, from the highest bit on, and its length.
    cut: (u64, usize),
}

impl CodedBlock {
    const EMPTY: Self = Self {
        coefficients: [[0.0; 8]; 8],
        is_flat: true,
        mode: Mode::Frame,
        scan: None,
        steps: [1.0; 4],
        index: 0,
        state: State::Ended,
        cut: (0, 0),
    };

    /// Reads the mean, the mode and the class.
    fn begin(&mut self, bits: &mut Bits<'_>, number: usize, scan: Option<&'static Scan>) {
        const MEAN_WEIGHT: f32 = 4.0;
        let head = (bits.window() >> (u64::BITS - BLOCK_HEAD)) as u32;
        bits.position += BLOCK_HEAD as usize;
        let mean = (head as i32) << (i32::BITS - BLOCK_HEAD) >> (i32::BITS - BLOCK_HEAD) >> 3;
        let class = (head & 3) as usize;
        *self = Self {
            scan,
            mode: if head & 4 == 0 { Mode::Frame } else { Mode::Fields },
            steps: if scan.is_some() {
                [high::step(number, class); 4]
            } else {
                steps(number, class)
            },
            state: State::Open,
            ..Self::EMPTY
        };
        self.coefficients[0][0] = mean as f32 * MEAN_WEIGHT;
    }

    /// Reads up to the end of the block or of the bits.
    fn go_on(&mut self, bits: &mut Bits<'_>, codes: &Codes) {
        if self.state != State::Open {
            return;
        }
        let scan = self.scan.unwrap_or_else(|| Scan::of(self.mode));
        let (cut, cut_length) = std::mem::take(&mut self.cut);
        // the first code ends behind what was cut of it, so that part counts only until then
        let mut window = cut | bits.window() >> cut_length;
        let mut known = Bits::WINDOW;
        let mut left = cut_length + bits.left();
        loop {
            if known < LONGEST as usize {
                bits.position = bits.end - left;
                window = bits.window();
                known = Bits::WINDOW;
            }
            let entry = codes.find((window >> (u64::BITS - LONGEST)) as u16);
            let length = usize::from(entry.length);
            if length > left {
                self.cut = (window & !(u64::MAX >> left), left);
                bits.position = bits.end;
                return;
            }
            window <<= length;
            known -= length;
            left -= length;
            match entry.meaning {
                Meaning::End => {
                    self.state = State::Ended;
                    bits.position = bits.end - left;
                    return;
                }
                Meaning::Invalid => break,
                Meaning::Level { run, level } => {
                    self.index += usize::from(run) + 1;
                    let Some(place) = scan.get(self.index) else { break };
                    if level != 0 {
                        self.is_flat = false;
                        self.coefficients[usize::from(place.row)][usize::from(place.column)] =
                            f32::from(level) * self.steps[usize::from(place.area)] * place.scale;
                    }
                }
            }
        }
        self.state = State::Damaged;
        bits.position = bits.end;
    }

    /// Brings the coefficients into the form of a transform of all lines.
    fn finish(&mut self) {
        if self.mode == Mode::Frame || self.is_flat || self.scan.is_some() {
            return;
        }
        let of_fields = std::mem::take(&mut self.coefficients);
        for (row, factors) in self.coefficients.iter_mut().zip(fields_to_frame()) {
            for (&factor, line) in factors.iter().zip(&of_fields) {
                for (sum, &coefficient) in row.iter_mut().zip(line) {
                    *sum += factor * coefficient;
                }
            }
        }
    }
}

/// The recorder could not read the macroblock from the tape and says so.
const fn is_marked_as_lost(head: u8) -> bool {
    head >> 4 == 0b0111 || head >> 4 == 0b1111
}

/// The blocks of five macroblocks.
pub(crate) struct Segment {
    pub(crate) blocks: [[CodedBlock; BLOCKS]; SEGMENT],
    of_macroblock: Spare,
    of_segment: Spare,
}

impl Segment {
    pub(crate) const fn new() -> Self {
        Self {
            blocks: [const { [CodedBlock::EMPTY; BLOCKS] }; SEGMENT],
            of_macroblock: Spare::new(),
            of_segment: Spare::new(),
        }
    }

    /// Reads the DIF blocks of a segment, and tells the first of them with damage, if any.
    pub(crate) fn read(&mut self, data: &[u8; SEGMENT * DIF_BLOCK], coding: Coding) -> Option<usize> {
        let codes = Codes::get();
        let scans = match coding {
            Coding::EightBlocks(kind) => Some(high::scans(kind)),
            Coding::FourBlocks | Coding::SixBlocks => None,
        };
        let compressed = data.as_chunks::<DIF_BLOCK>().0;
        self.of_segment.clear();
        for (blocks, data) in self.blocks.iter_mut().zip(compressed) {
            let number = usize::from(data[3] & 0xF);
            self.of_macroblock.clear();
            for room in coding.rooms() {
                let mut bits = Bits {
                    data,
                    position: room.start * 8,
                    end: room.end * 8,
                };
                if let Some(block) = room.block {
                    let scan = scans.map(|scans| &scans[usize::from(block >= LUMA_BLOCKS)]);
                    blocks[block].begin(&mut bits, number, scan);
                    blocks[block].go_on(&mut bits, codes);
                }
                self.of_macroblock.add(bits);
            }
            let mut bits = self.of_macroblock.bits();
            for block in blocks {
                block.go_on(&mut bits, codes);
            }
            self.of_segment.add(bits);
        }
        let mut bits = self.of_segment.bits();
        for block in self.blocks.iter_mut().flatten() {
            block.go_on(&mut bits, codes);
        }
        self.blocks.iter_mut().flatten().for_each(CodedBlock::finish);
        let is_damaged = |(index, blocks): (usize, &[CodedBlock; BLOCKS])| {
            let is_whole = blocks.iter().all(|block| block.state == State::Ended);
            (!is_whole && !is_marked_as_lost(compressed[index][3])).then_some(index)
        };
        self.blocks.iter().enumerate().find_map(is_damaged)
    }
}
