//! Huffman tables and the bit reader of the entropy coded data.

use super::{Damage, NATURAL_ORDER, corrupt};
use crate::{Result, prelude::*};

pub(super) const FAST_BITS: u32 = 9;
/// Combined lookup: code and its extra bits resolved from this many bits.
pub(super) const LOOKUP_BITS: u32 = 11;
pub(super) const END_OF_BLOCK: usize = 0xFF;
/// The longest code together with the most extra bits it can have.
const LONGEST_SYMBOL: u32 = 16 + 15;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    Dc,
    Ac,
}

impl Class {
    pub(super) const fn of(bits: u8) -> Option<Self> {
        match bits {
            0 => Some(Self::Dc),
            1 => Some(Self::Ac),
            _ => None,
        }
    }
}

/// A whole code with its extra bits: the value, how far the coefficient index moves and the bits taken; 0 bits when the prefix holds no whole symbol.
#[derive(Clone, Copy, Default)]
pub(super) struct Entry(u32);

impl Entry {
    const fn new(value: i16, advance: u8, bits: u32) -> Self {
        Self((value as u16 as u32) << 16 | (advance as u32) << 8 | bits)
    }

    #[inline(always)]
    pub(super) const fn value(self) -> i16 {
        (self.0 >> 16) as i16
    }

    /// Run + 1 (the coefficient lands at k + run), 16 for ZRL (value 0), `END_OF_BLOCK` for the end of the block.
    #[inline(always)]
    pub(super) const fn advance(self) -> usize {
        (self.0 >> 8) as usize & 0xFF
    }

    #[inline(always)]
    pub(super) const fn bits(self) -> u32 {
        self.0 & 0xFF
    }
}

pub(super) struct Huffman {
    pub(super) fast: Box<[(u8, u8); 1 << FAST_BITS]>,
    pub(super) maxcode: [i32; 18],
    pub(super) valoffset: [i32; 17],
    pub(super) values: Vec<u8>,
    pub(super) lookup: Box<[Entry; 1 << LOOKUP_BITS]>,
}

pub(super) fn extend(v: i32, s: u32) -> i32 {
    if s == 0 {
        0
    } else if v < 1 << (s - 1) {
        v - (1 << s) + 1
    } else {
        v
    }
}

impl Huffman {
    pub(super) fn new(class: Class, bits: &[u8; 16], values: &[u8]) -> Result<Self> {
        let mut fast = Box::new([(0_u8, 0_u8); 1 << FAST_BITS]);
        let mut lookup = Box::new([Entry::default(); 1 << LOOKUP_BITS]);
        let mut maxcode = [-1_i32; 18];
        let mut valoffset = [0_i32; 17];
        let mut code = 0_i32;
        let mut k = 0_usize;
        for len in 1..=16_usize {
            let count = usize::from(bits[len - 1]);
            valoffset[len] = k as i32 - code;
            for _ in 0..count {
                let symbol = *values.get(k).ok_or_else(|| {
                    corrupt("Huffman table shorter than its counts").with_kind(crate::ErrorKind::Truncated)
                })?;
                if code >= 1 << len {
                    return Err(corrupt("Huffman code overflow"));
                }
                if len as u32 <= FAST_BITS {
                    let shift = FAST_BITS - len as u32;
                    let start = (code as usize) << shift;
                    for slot in &mut fast[start..start + (1 << shift)] {
                        *slot = (symbol, len as u8);
                    }
                }
                let (run, size) = match class {
                    Class::Ac => (symbol >> 4, u32::from(symbol & 15)),
                    Class::Dc => (0, u32::from(symbol)),
                };
                let total = len as u32 + size;
                if total <= LOOKUP_BITS {
                    let advance = match (class, run, size) {
                        (Class::Dc, ..) => Some(0),
                        (_, 0, 0) => Some(END_OF_BLOCK as u8),
                        (_, 15, 0) => Some(16),
                        (_, _, 0) => None,
                        _ => Some(run + 1),
                    };
                    let free = LOOKUP_BITS - total;
                    let start = (code as usize) << size << free;
                    for (extra, slots) in lookup[start..start + (1 << size << free)]
                        .chunks_exact_mut(1 << free)
                        .enumerate()
                    {
                        if let Some(advance) = advance {
                            slots.fill(Entry::new(extend(extra as i32, size) as i16, advance, total));
                        }
                    }
                }
                code += 1;
                k += 1;
            }
            if count > 0 {
                maxcode[len] = code - 1;
            }
            code <<= 1;
        }
        maxcode[17] = i32::MAX;
        Ok(Self {
            fast,
            maxcode,
            valoffset,
            values: values.to_vec(),
            lookup,
        })
    }
}

/// Whether whole bytes that no symbol used are left up to the next marker. Encoders that write words fill the last one with ones or zeros, so such bytes do not count.
pub(in crate::codecs::jpeg) fn has_unused_data(unread: &[u8]) -> bool {
    let end = unread
        .array_windows()
        .position(|&[byte, next]| byte == 0xFF && next != 0)
        .unwrap_or(unread.len());
    unread[..end].iter().any(|&byte| is_data(byte))
}

fn is_data(byte: u8) -> bool {
    byte != 0 && byte != 0xFF
}

/// The next bits of the stream, the first one on top; `count` of them are valid, the rest are zero.
///
/// The hot loops keep it in a local variable, so in registers: behind the reference to [`Bits`] every symbol would wait for the store of the one before.
#[derive(Clone, Copy, Default)]
pub(super) struct Window {
    pub(super) acc: u64,
    pub(super) count: u32,
}

impl Window {
    #[inline(always)]
    pub(super) fn consume(&mut self, n: u32) {
        self.acc <<= n;
        self.count -= n;
    }

    #[inline(always)]
    pub(super) fn entry(self, h: &Huffman) -> Entry {
        h.lookup[(self.acc >> (64 - LOOKUP_BITS)) as usize]
    }

    /// The next symbol, taken; needs 16 valid bits.
    #[inline(always)]
    pub(super) fn symbol(&mut self, h: &Huffman) -> Result<u8> {
        let (symbol, len) = h.fast[(self.acc >> (64 - FAST_BITS)) as usize];
        if len > 0 {
            self.consume(u32::from(len));
            return Ok(symbol);
        }
        let code16 = (self.acc >> 48) as i32;
        for l in FAST_BITS as usize + 1..=16 {
            let code = code16 >> (16 - l);
            if code <= h.maxcode[l] {
                self.consume(l as u32);
                return h
                    .values
                    .get((code + h.valoffset[l]) as usize)
                    .copied()
                    .ok_or_else(|| corrupt("Huffman symbol out of range"));
            }
        }
        Err(corrupt("invalid Huffman code"))
    }

    /// `n` (1..=16) raw bits; needs `n` valid ones.
    #[inline(always)]
    pub(super) fn bits(&mut self, n: u32) -> u32 {
        let v = (self.acc >> (64 - n)) as u32;
        self.consume(n);
        v
    }

    /// The value of `n` extra bits; needs `n` valid ones.
    #[inline(always)]
    pub(super) fn receive(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        extend(self.bits(n) as i32, n)
    }
}

/// MSB-first reader over entropy-coded data: removes stuffed zeros, stops at a marker and then supplies zeros.
pub(super) struct Bits<'a> {
    data: &'a [u8],
    pub(super) at: usize,
    pub(super) window: Window,
    marker: Option<u8>,
    /// Zero bits supplied after the data ended; more than the window holds means some of them were consumed.
    padded: usize,
    /// `Damage::Reject`: an interval between restart markers has to end where its data ends.
    pub(super) strict: bool,
}

impl<'a> Bits<'a> {
    pub(super) fn new(data: &'a [u8], at: usize, damage: Damage) -> Self {
        Self {
            data,
            at,
            window: Window::default(),
            marker: None,
            padded: 0,
            strict: damage == Damage::Reject,
        }
    }
}

impl Bits<'_> {
    /// `window` with at least 57 valid bits.
    #[inline(always)]
    fn refill(&mut self, mut window: Window) -> Window {
        // The next 8 bytes hold no 0xFF (no stuffing, no marker): take as many whole bytes as fit.
        if let Some(next) = self.data.get(self.at..)
            && let Some(next) = next.first_chunk::<8>()
        {
            let word = u64::from_be_bytes(*next);
            if (!word).wrapping_sub(0x0101_0101_0101_0101) & word & 0x8080_8080_8080_8080 == 0 {
                let bits = (64 - window.count) & !7;
                let kept = word >> (64 - bits) << (64 - bits);
                window.acc |= kept >> window.count;
                window.count += bits;
                self.at += bits as usize / 8;
                return window;
            }
        }
        self.refill_bytes(window)
    }

    #[inline(never)]
    fn refill_bytes(&mut self, mut window: Window) -> Window {
        while window.count <= 56 {
            let mut byte = 0_u8;
            if self.marker.is_none() {
                match self.data.get(self.at) {
                    Some(&0xFF) => match self.data.get(self.at + 1) {
                        Some(&0x00) => {
                            byte = 0xFF;
                            self.at += 2;
                        }
                        Some(&m) => self.marker = Some(m),
                        None => self.marker = Some(0xD9),
                    },
                    Some(&b) => {
                        byte = b;
                        self.at += 1;
                    }
                    None => self.marker = Some(0xD9),
                }
            }
            if self.marker.is_some() {
                self.padded = self.padded.saturating_add(8);
            }
            window.acc |= u64::from(byte) << (56 - window.count);
            window.count += 8;
        }
        window
    }

    /// The window with enough bits for any symbol and its extra bits.
    #[inline(always)]
    pub(super) fn ready(&mut self, window: Window) -> Window {
        if window.count < LONGEST_SYMBOL {
            self.refill(window)
        } else {
            window
        }
    }

    pub(super) fn overrun(&self) -> bool {
        self.padded > self.window.count as usize
    }

    /// [`has_unused_data`] including the bytes already taken into the accumulator.
    fn has_unused_data(&self) -> bool {
        let read = (self.window.count as usize).saturating_sub(self.padded);
        let whole = (self.window.acc << (read % 8)).to_be_bytes();
        if whole.iter().take(read / 8).any(|&byte| is_data(byte)) {
            return true;
        }
        if self.marker.is_some() {
            return false;
        }
        has_unused_data(self.data.get(self.at..).unwrap_or_default())
    }

    /// With `Damage::Reject`: a damaged code, or bytes that got lost, leave the decoder with too few or too many bits at the end of the interval.
    pub(super) fn check_interval_end(&self) -> Result<()> {
        if !self.strict {
            return Ok(());
        }
        if self.overrun() {
            return Err(corrupt("truncated scan").with_kind(crate::ErrorKind::Truncated));
        }
        if self.has_unused_data() {
            return Err(corrupt("data left over in a scan"));
        }
        Ok(())
    }

    #[inline(always)]
    fn with(&mut self, n: u32) -> &mut Window {
        if self.window.count < n {
            self.window = self.refill(self.window);
        }
        &mut self.window
    }

    /// `n` (1..=16) raw bits.
    #[inline(always)]
    pub(super) fn bits(&mut self, n: u32) -> u32 {
        self.with(n).bits(n)
    }

    #[inline(always)]
    pub(super) fn bit(&mut self) -> bool {
        self.bits(1) != 0
    }

    #[inline(always)]
    pub(super) fn receive(&mut self, n: u32) -> i32 {
        self.with(n).receive(n)
    }

    #[inline(always)]
    pub(super) fn symbol(&mut self, h: &Huffman) -> Result<u8> {
        self.with(16).symbol(h)
    }

    /// Position of the next `RSTn` marker at or after the read position (stops at any other marker), as its number 0 to 7.
    pub(super) fn find_restart(&mut self) -> Option<u8> {
        let mut at = self.at;
        if self.marker.is_some() {
            self.marker = None;
        }
        loop {
            at += self.data.get(at..)?.iter().position(|&b| b == 0xFF)?;
            match *self.data.get(at + 1)? {
                0x00 => at += 2,
                0xFF => at += 1,
                m @ 0xD0..=0xD7 => {
                    self.at = at;
                    return Some(m - 0xD0);
                }
                _ => return None,
            }
        }
    }

    pub(super) fn restart(&mut self, expected: u8) -> Result<()> {
        self.check_interval_end()?;
        self.window = Window::default();
        self.padded = 0;
        let marker = match self.marker.take() {
            Some(m) => m,
            None => loop {
                match self.data.get(self.at..self.at + 2) {
                    Some([0xFF, m]) if *m != 0 && *m != 0xFF => break *m,
                    Some(_) => self.at += 1,
                    None => return Err(corrupt("missing restart marker")),
                }
            },
        };
        if marker != 0xD0 + expected {
            return Err(corrupt(format!("restart marker {marker:#04X}, expected RST{expected}")));
        }
        self.at += 2;
        Ok(())
    }
}

/// Where the last of `k` coefficients in zigzag order lies, `NATURAL_ORDER[k - 1]`. Counts past the block, which are an error, wrap around: a partial decode keeps the block up to there, and its DC coefficient must survive.
const PLACE: [u8; 128] = {
    let mut places = [0; 128];
    let mut k = 1;
    while k < 128 {
        places[k] = NATURAL_ORDER[(k - 1) & 63] as u8;
        k += 1;
    }
    places
};

/// Decodes one block into `block` (natural order; must be zero on entry); returns the new DC predictor and the end of the block in zigzag order (1: only the DC coefficient).
#[inline(always)]
pub(super) fn decode_block(
    bits: &mut Bits<'_>,
    dc: &Huffman,
    ac: &Huffman,
    pred: i32,
    block: &mut [i16; 64],
) -> Result<(i32, usize)> {
    let mut window = bits.window;
    let decoded = decode_symbols(bits, &mut window, dc, ac, pred, block);
    bits.window = window;
    decoded
}

#[inline(always)]
fn decode_symbols(
    bits: &mut Bits<'_>,
    window: &mut Window,
    dc: &Huffman,
    ac: &Huffman,
    pred: i32,
    block: &mut [i16; 64],
) -> Result<(i32, usize)> {
    const MAX_DC_CATEGORY: u32 = 11;
    *window = bits.ready(*window);
    let entry = window.entry(dc);
    let difference = if entry.bits() > 0 {
        window.consume(entry.bits());
        i32::from(entry.value())
    } else {
        let category = u32::from(window.symbol(dc)?);
        if category > MAX_DC_CATEGORY {
            return Err(corrupt("DC category above 11"));
        }
        window.receive(category)
    };
    let dcval = pred + difference;
    block[0] = dcval as i16;
    let mut k = 1_usize;
    while k < 64 {
        *window = bits.ready(*window);
        let entry = window.entry(ac);
        if entry.bits() > 0 {
            window.consume(entry.bits());
            if entry.advance() == END_OF_BLOCK {
                break;
            }
            // ZRL stores its zero at a position that is still zero.
            k += entry.advance();
            block[usize::from(PLACE[k & 127]) & 63] = entry.value();
            continue;
        }
        let symbol = window.symbol(ac)?;
        let (run, size) = (usize::from(symbol >> 4), u32::from(symbol & 15));
        if size == 0 {
            if run == 15 {
                k += 16;
                continue;
            }
            break;
        }
        k += run;
        if k > 63 {
            return Err(corrupt("AC run past the block"));
        }
        k += 1;
        block[usize::from(PLACE[k]) & 63] = window.receive(size) as i16;
    }
    if k > 64 {
        return Err(corrupt("AC run past the block"));
    }
    Ok((dcval, k))
}
