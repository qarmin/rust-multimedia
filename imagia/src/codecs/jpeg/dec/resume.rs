//! What follows a damaged stretch in a sequential scan without restart markers. The codes fall into step again after it, but nothing tells which block that is nor its brightness, as every DC value is a difference to the one before. The readable chains are found here and put in their place by [`place`].

pub(in crate::codecs::jpeg) mod borrowed;
mod edges;
mod place;
mod progressive;
mod seams;

use super::{Class, Coefficients, FAST_BITS, Huffman, MAX_COMPS_IN_SCAN, NATURAL_ORDER, Process, extend, read_header};
use crate::{Limits, prelude::*};

const EOI: u8 = 0xD9;
const SOI: u8 = 0xD8;
/// MCUs that have to follow each other without a fault for a place to count as readable again.
const PROBE_MCUS: usize = 8;
/// Blocks read in vain while places are tried, in all: bounds the time spent on a file that is mostly noise.
const MOST_PROBED_BLOCKS: usize = 60_000_000;
/// The same byte repeated this often is not entropy coded data, unless it stands for blocks without any change.
const LONGEST_RUN: usize = 16;
/// Samples of 8 bits give no dequantised coefficient beyond these, the rounding of the encoder aside.
const MAX_AC: i32 = 1400;
const MAX_DC_CHANGE: i32 = 2048;
/// Steps between two DC values of a chain; far more than a picture has, as unnoticed damage adds up.
const MAX_DC: i32 = 1 << 14;
/// No encoder of 8 bits has steps as large as this.
const MAX_QUANT: u16 = 2048;
const MAX_DC_CATEGORY: u8 = 11;

/// The tables of the blocks of an MCU, in their order.
struct BlockKind {
    dc: usize,
    ac: usize,
    quant: usize,
    /// Which component of the frame, and the place of the block in the MCU of that component.
    component: usize,
    at: (usize, usize),
}

struct Layout {
    kinds: Vec<BlockKind>,
    dc: Vec<Huffman>,
    ac: Vec<Huffman>,
    quant: Vec<[u16; 64]>,
    mcus_x: usize,
    mcus_y: usize,
}

/// A value for every component.
type Offsets = [i32; MAX_COMPS_IN_SCAN];

/// Consecutive MCUs that were read without a fault; their DC values count from an unknown start.
#[derive(Clone, Copy, Debug)]
struct Chain {
    first: usize,
    count: usize,
}

#[derive(Default)]
struct Mcus {
    blocks: Vec<[i16; 64]>,
    dc: Vec<i32>,
}

/// The entropy coded bytes without stuffing.
struct Scan {
    bytes: Vec<u8>,
    /// Stretches that cannot be data: markers inside of the scan, long runs of one byte.
    unreadable: Vec<(usize, usize)>,
    has_end: bool,
}

impl Scan {
    fn exclude(&mut self, stretches: Vec<(usize, usize)>) {
        self.unreadable.extend(stretches);
        self.unreadable.sort_unstable();
    }

    /// At least 57 bits from the bit `at` on, then zeros.
    #[inline(always)]
    fn window(&self, at: usize) -> u64 {
        let byte = at / 8;
        let word = self.bytes.get(byte..byte + 8).map_or_else(
            || {
                let rest = self.bytes.get(byte..).unwrap_or_default();
                let mut last = [0; 8];
                last[..rest.len()].copy_from_slice(rest);
                u64::from_be_bytes(last)
            },
            |next| u64::from_be_bytes([next[0], next[1], next[2], next[3], next[4], next[5], next[6], next[7]]),
        );
        word << (at % 8)
    }
}

/// Where the scan that starts at `start` ends: the first end marker behind which the file or another picture follows, else the last one.
fn end_of_scan(data: &[u8], start: usize) -> Option<usize> {
    let mut last = None;
    for at in start..data.len().saturating_sub(1) {
        if data[at..at + 2] != [0xFF, EOI] {
            continue;
        }
        let rest = &data[at + 2..];
        if rest.is_empty() || rest.starts_with(&[0xFF, SOI]) || rest.iter().take(LONGEST_RUN).all(|&b| b == 0) {
            return Some(at);
        }
        last = Some(at);
    }
    last
}

fn unstuffed(data: &[u8], start: usize) -> Scan {
    unstuffed_until(data, start, end_of_scan(data, start))
}

fn unstuffed_until(data: &[u8], start: usize, end: Option<usize>) -> Scan {
    let coded = &data[start..end.unwrap_or(data.len())];
    let mut bytes = Vec::with_capacity(coded.len());
    let mut unreadable = Vec::new();
    let mut at = 0;
    while at < coded.len() {
        let byte = coded[at];
        at += 1;
        if byte != 0xFF {
            bytes.push(byte);
            continue;
        }
        match coded.get(at) {
            Some(0) => {
                bytes.push(0xFF);
                at += 1;
            }
            Some(0xFF) => {}
            _ => {
                unreadable.push((bytes.len(), bytes.len()));
                at += 1;
            }
        }
    }
    Scan {
        bytes,
        unreadable,
        has_end: end.is_some(),
    }
}

#[inline(always)]
fn symbol(table: &Huffman, window: u64) -> Option<(u8, u32)> {
    let (symbol, len) = table.fast[(window >> (64 - FAST_BITS)) as usize];
    if len > 0 {
        return Some((symbol, u32::from(len)));
    }
    let code16 = (window >> 48) as i32;
    for len in FAST_BITS as usize + 1..=16 {
        let code = code16 >> (16 - len);
        if code <= table.maxcode[len] {
            let symbol = table.values.get((code + table.valoffset[len]) as usize)?;
            return Some((*symbol, len as u32));
        }
    }
    None
}

#[inline(always)]
fn extra(window: u64, skipped: u32, size: u32) -> i32 {
    if size == 0 {
        return 0;
    }
    extend((window << skipped >> (64 - size)) as i32, size)
}

/// Reads one block from the bit `at` on; the change of its DC value and the bit after it, `None` for what no encoder writes.
#[inline(always)]
fn read_block(
    scan: &Scan,
    layout: &Layout,
    kind: &BlockKind,
    mut at: usize,
    block: &mut [i16; 64],
) -> Option<(i32, usize)> {
    let quant = &layout.quant[kind.quant];
    let window = scan.window(at);
    let (size, len) = symbol(&layout.dc[kind.dc], window)?;
    if size > MAX_DC_CATEGORY {
        return None;
    }
    let change = extra(window, len, u32::from(size));
    if change.abs() * i32::from(quant[0]) > MAX_DC_CHANGE + i32::from(quant[0]) {
        return None;
    }
    at += (len + u32::from(size)) as usize;
    let table = &layout.ac[kind.ac];
    let mut k = 1;
    while k < 64 {
        let window = scan.window(at);
        let (code, len) = symbol(table, window)?;
        let (run, size) = (usize::from(code >> 4), u32::from(code & 15));
        at += (len + size) as usize;
        if size == 0 {
            if run == 15 {
                k += 16;
                continue;
            }
            break;
        }
        k += run;
        let place = *NATURAL_ORDER.get(k)?;
        let value = extra(window, len, size);
        let step = i32::from(quant[place & 63]);
        if value.abs() * step > MAX_AC + step {
            return None;
        }
        block[place & 63] = value as i16;
        k += 1;
    }
    (k <= 64).then_some((change, at))
}

struct Chains<'a> {
    scan: &'a Scan,
    layout: &'a Layout,
    mcus: Mcus,
    probed: usize,
}

impl<'a> Chains<'a> {
    fn new(scan: &'a Scan, layout: &'a Layout) -> Self {
        Self {
            scan,
            layout,
            mcus: Mcus::default(),
            probed: 0,
        }
    }

    /// Chains of at most `longest` MCUs.
    fn read_all(scan: &'a Scan, layout: &'a Layout, longest: usize) -> (Mcus, Vec<Chain>) {
        let mut chains = Self::new(scan, layout);
        let found = chains.all(longest);
        (chains.mcus, found)
    }

    fn limit(&self) -> usize {
        self.scan.bytes.len() * 8
    }

    /// Reads MCUs from the bit `at` on up to a fault or the bit `end`; the bit where the first one begins that was not read.
    fn read(&mut self, mut at: usize, end: usize, most: usize) -> (Chain, usize) {
        let kinds = &self.layout.kinds;
        let first = self.mcus.dc.len() / kinds.len();
        let mut preds = [0; MAX_COMPS_IN_SCAN];
        let mut count = 0;
        while count < most {
            let (mut next, mut before) = (at, preds);
            let is_whole = kinds.iter().all(|kind| {
                let mut block = [0; 64];
                let read = read_block(self.scan, self.layout, kind, next, &mut block).filter(|&(_, bit)| bit <= end);
                let Some((change, bit)) = read else { return false };
                before[kind.component] += change;
                if before[kind.component].abs() > MAX_DC {
                    return false;
                }
                self.mcus.blocks.push(block);
                self.mcus.dc.push(before[kind.component]);
                next = bit;
                true
            });
            if !is_whole {
                self.mcus.blocks.truncate((first + count) * kinds.len());
                self.mcus.dc.truncate((first + count) * kinds.len());
                break;
            }
            (at, preds) = (next, before);
            count += 1;
        }
        (Chain { first, count }, at)
    }

    fn is_readable(&mut self, mut at: usize, end: usize) -> bool {
        for _ in 0..PROBE_MCUS {
            for kind in &self.layout.kinds {
                self.probed += 1;
                match read_block(self.scan, self.layout, kind, at, &mut [0; 64]) {
                    Some((_, bit)) if bit <= end => at = bit,
                    _ => return false,
                }
            }
        }
        true
    }

    fn all(&mut self, longest: usize) -> Vec<Chain> {
        let mut chains = Vec::new();
        let mut at = 0;
        let mut stretches = self.scan.unreadable.iter().copied().peekable();
        let most = self.layout.mcus_x * self.layout.mcus_y;
        while at < self.limit() {
            while stretches.next_if(|&(from, _)| from * 8 <= at).is_some() {}
            let (end, behind) = stretches
                .peek()
                .map_or((self.limit(), self.limit()), |&(from, to)| (from * 8, to * 8));
            let (chain, stop) = self.read(at, end, longest);
            if chain.count > 0 {
                chains.push(chain);
            }
            let total = self.mcus.dc.len() / self.layout.kinds.len();
            // twice the picture: a file with parts of another one, or damage that reads as data
            if total > 2 * most || self.probed > MOST_PROBED_BLOCKS {
                break;
            }
            let found = (stop + 1..end).find(|&bit| self.probed > MOST_PROBED_BLOCKS || self.is_readable(bit, end));
            at = found.unwrap_or_else(|| behind.max(stop + 1));
        }
        chains
    }
}

fn runs_of_one_byte(bytes: &[u8]) -> Vec<(usize, usize)> {
    let mut runs = Vec::new();
    let mut from = 0;
    while from < bytes.len() {
        let len = bytes[from..].iter().take_while(|&&b| b == bytes[from]).count();
        if len >= LONGEST_RUN {
            runs.push((from, from + len));
        }
        from += len;
    }
    runs
}

/// The longest run, when it stands out from the others as a wiped sector does.
fn longest_by_far(runs: &[(usize, usize)]) -> Option<(usize, usize)> {
    const LEAST_WIPED: usize = 256;
    const TIMES_LONGER: usize = 4;
    let len = |&(from, to): &(usize, usize)| to - from;
    let longest = *runs.iter().max_by_key(|run| len(run))?;
    let next = runs.iter().filter(|&&run| run != longest).map(len).max().unwrap_or(0);
    (len(&longest) >= LEAST_WIPED.max(next * TIMES_LONGER)).then_some(longest)
}

/// Whether a run of `byte` stands for blocks that do not differ from the one before them, as in an empty sky.
fn is_flat(layout: &Layout, byte: u8) -> bool {
    let scan = Scan {
        bytes: vec![byte; 1 << 10],
        unreadable: Vec::new(),
        has_end: false,
    };
    let mut at = 0;
    layout.kinds.iter().all(|kind| {
        let mut block = [0; 64];
        match read_block(&scan, layout, kind, at, &mut block) {
            Some((0, bit)) if block == [0; 64] => {
                at = bit;
                true
            }
            _ => false,
        }
    })
}

/// A file whose picture is a single sequential scan.
struct Opened {
    /// As they are read up to the first damage.
    coefficients: Coefficients,
    layout: Layout,
    start: usize,
    restart_interval: usize,
}

fn opened(data: &[u8], limits: &Limits) -> Option<Opened> {
    let coefficients = super::read_coefficients_with(data, limits, super::Damage::Keep).ok()?;
    let (frame, parser, first) = read_header(data, true, None).ok()?;
    if frame.process != Process::Sequential || first.comps.len() != frame.comps.len() {
        return None;
    }
    let stream = &parser.stream;
    let table = |class, slots: &[usize]| {
        (0..first.comps.len())
            .map(|k| stream.table(class, slots[k], first.tables).ok())
            .collect::<Option<Vec<_>>>()
    };
    let comps = &coefficients.comps;
    let kinds = first
        .comps
        .iter()
        .enumerate()
        .flat_map(|(k, &component)| {
            let (across, down) = (comps[component].h, comps[component].v);
            (0..down * across).map(move |n| BlockKind {
                dc: k,
                ac: k,
                quant: component,
                component,
                at: (n % across, n / across),
            })
        })
        .collect();
    let layout = Layout {
        kinds,
        dc: table(Class::Dc, &first.td)?,
        ac: table(Class::Ac, &first.ta)?,
        quant: comps.iter().map(|c| c.quant).collect(),
        mcus_x: comps[0].blocks_w / comps[0].h,
        mcus_y: comps[0].blocks_h / comps[0].v,
    };
    if layout.quant.iter().flatten().any(|&step| step > MAX_QUANT) {
        return None;
    }
    Some(Opened {
        coefficients,
        layout,
        start: first.start,
        restart_interval: first.restart_interval,
    })
}

/// The data from `start` on without the long runs of one byte that no picture gives, and the runs that an empty part of it may give.
fn scan_of(data: &[u8], start: usize, layout: &Layout) -> (Scan, Vec<(usize, usize)>) {
    let mut scan = unstuffed(data, start);
    let (flat, others) = runs_of_one_byte(&scan.bytes)
        .into_iter()
        .partition(|&(from, _)| is_flat(layout, scan.bytes[from]));
    scan.exclude(others);
    (scan, flat)
}

/// The coefficients of a damaged file with what follows the damage in its place; `None` when nothing follows it or the file is of another kind.
pub(in crate::codecs::jpeg) fn resumed(data: &[u8], limits: &Limits) -> Option<Coefficients> {
    progressive::resumed(data, limits).or_else(|| resumed_sequential(data, limits))
}

fn resumed_sequential(data: &[u8], limits: &Limits) -> Option<Coefficients> {
    let Opened {
        mut coefficients,
        layout,
        start,
        restart_interval,
    } = opened(data, limits)?;
    if restart_interval != 0 {
        return None;
    }
    let (mut scan, flat) = scan_of(data, start, &layout);
    let total = layout.mcus_x * layout.mcus_y;
    let (mut mcus, mut chains) = Chains::read_all(&scan, &layout, total);
    let count: usize = chains.iter().map(|chain| chain.count).sum();
    if count > total
        && let Some(run) = longest_by_far(&flat)
    {
        // more than the picture has: the run is no empty part of it
        scan.exclude(vec![run]);
        (mcus, chains) = Chains::read_all(&scan, &layout, total);
    }
    place::place(&layout, &mcus, &chains, scan.has_end, &mut coefficients).then_some(coefficients)
}
