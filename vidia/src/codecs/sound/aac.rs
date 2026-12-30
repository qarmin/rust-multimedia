//! Syntax of AAC packets, `raw_data_block` of ISO/IEC 14496-3 section 4.4.2. Nothing is decoded, but every code is read,
//! so damage shows as an impossible value or as a packet that ends in the wrong place.

mod config;

use std::{iter, sync::LazyLock};

pub(crate) use config::Config;
use config::Profile;

use super::aac_tables::{LENGTH_SHIFT, SCALE_FACTORS, SPECTRAL};
use crate::decoders::common::blocks::bits::{BitReader, CodeTable};

const EIGHT_SHORT: u32 = 2;
const SHORT_WINDOWS: usize = 8;
const FRAME_LENGTH: usize = 1024;

const ZERO_BOOK: u8 = 0;
const FIRST_PAIR_BOOK: u8 = 5;
const ESCAPE_BOOK: u8 = 11;
const RESERVED_BOOK: u8 = 12;
const NOISE_BOOK: u8 = 13;

/// What is wrong with a packet.
pub(super) type Fault = &'static str;
type Checked<T = ()> = Result<T, Fault>;

const CUT: Fault = "AAC packet: it ends too early";

struct Codes {
    scale_factors: CodeTable<u8>,
    spectral: Vec<CodeTable<Tail>>,
}

/// What follows a code of the spectrum.
#[derive(Clone, Copy, Default)]
struct Tail {
    signs: u8,
    escapes: u8,
}

static CODES: LazyLock<Codes> = LazyLock::new(|| Codes {
    scale_factors: table(&SCALE_FACTORS, |index| index as u8),
    spectral: (1..)
        .zip(SPECTRAL)
        .map(|(book, codes)| table(codes, |index| tail(book, index)))
        .collect(),
});

fn table<T: Copy + Default>(codes: &[u32], value: impl Fn(usize) -> T) -> CodeTable<T> {
    CodeTable::new(codes.iter().enumerate().map(move |(index, &code)| {
        (
            code & ((1 << LENGTH_SHIFT) - 1),
            (code >> LENGTH_SHIFT) as u8,
            value(index),
        )
    }))
}

fn tail(book: u8, index: usize) -> Tail {
    const ESCAPED: usize = 16;
    let (values, base) = match book {
        3 | 4 => (4, 3),
        7 | 8 => (2, 8),
        9 | 10 => (2, 13),
        ESCAPE_BOOK => (2, ESCAPED + 1),
        _ => return Tail::default(),
    };
    let mut tail = Tail::default();
    let mut rest = index;
    for _ in 0..values {
        tail.signs += u8::from(!rest.is_multiple_of(base));
        tail.escapes += u8::from(rest % base == ESCAPED);
        rest /= base;
    }
    tail
}

const SINGLE_CHANNEL: u32 = 0;
const CHANNEL_PAIR: u32 = 1;
const COUPLING: u32 = 2;
const LOW_FREQUENCY: u32 = 3;
const DATA: u32 = 4;
const PROGRAM: u32 = 5;
const FILL: u32 = 6;
/// Three kinds with numbers of four bits.
const MOST_ELEMENTS: u32 = 48;

/// The elements with channels of a frame, which are the same in all frames of a stream.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct Shape {
    /// Kind and number of each element in one byte, the last ones lowest.
    elements: u64,
    count: u32,
    has_program: bool,
    pub(super) channels: u16,
}

impl Shape {
    const fn add(&mut self, kind: u32, number: u32) {
        /// Tells an element from none.
        const EXISTS: u32 = 0x80;
        self.elements = self.elements << 8 | (EXISTS | kind << 4 | number) as u64;
        self.count += 1;
        self.channels += if kind == CHANNEL_PAIR { 2 } else { 1 };
    }

    #[cfg(all(
        feature = "repair",
        feature = "sound",
        feature = "mp4",
        any(
            feature = "h264",
            feature = "hevc",
            feature = "dnxhd",
            feature = "mjpeg",
            feature = "prores",
            feature = "h263",
            feature = "av1"
        )
    ))]
    /// `channelConfiguration` with these elements, table 1.19.
    pub(super) fn configuration(self) -> Option<u8> {
        const SINGLE: u8 = SINGLE_CHANNEL as u8;
        const PAIR: u8 = CHANNEL_PAIR as u8;
        const LOW: u8 = LOW_FREQUENCY as u8;
        const ORDERS: [&[u8]; 7] = [
            &[SINGLE],
            &[PAIR],
            &[SINGLE, PAIR],
            &[SINGLE, PAIR, SINGLE],
            &[SINGLE, PAIR, PAIR],
            &[SINGLE, PAIR, PAIR, LOW],
            &[SINGLE, PAIR, PAIR, PAIR, LOW],
        ];
        let kinds = self.elements.to_be_bytes().map(|element| element >> 4 & 7);
        let first = kinds.len().checked_sub(self.count as usize)?;
        let number = ORDERS.iter().position(|&order| kinds.get(first..) == Some(order))?;
        u8::try_from(number + 1).ok()
    }
}

/// What was read at the start of some data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Block {
    pub(super) bytes: usize,
    pub(super) shape: Shape,
}

/// Reads a whole packet.
pub(super) fn check(config: &Config, packet: &[u8]) -> Checked {
    let block = read(config, packet)?;
    // some programs fill packets up with zeros
    if packet.iter().skip(block.bytes).any(|&byte| byte != 0) {
        return Err("AAC packet: data behind its end");
    }
    Ok(())
}

/// Reads one frame, whatever comes behind it.
pub(super) fn read(config: &Config, data: &[u8]) -> Checked<Block> {
    let mut parser = Parser {
        bits: BitReader::new(data),
        config: *config,
    };
    let mut shape = Shape::default();
    loop {
        match parser.bits.read(3) {
            kind @ (SINGLE_CHANNEL | LOW_FREQUENCY) => {
                shape.add(kind, parser.bits.read(4));
                parser.channel(None)?;
            }
            CHANNEL_PAIR => {
                shape.add(CHANNEL_PAIR, parser.bits.read(4));
                parser.pair()?;
            }
            COUPLING => parser.coupling()?,
            DATA => parser.data(),
            PROGRAM => {
                shape.has_program = true;
                parser.program();
            }
            FILL => parser.fill(),
            _ => break,
        }
        if parser.bits.is_overread() {
            return Err(CUT);
        }
        if shape.count > MOST_ELEMENTS {
            return Err("AAC packet: more elements than numbers for them");
        }
    }
    if parser.bits.is_overread() {
        return Err(CUT);
    }
    // the bits up to the next byte have no set value
    parser.align();
    Ok(Block {
        bytes: parser.bits.position() / 8,
        shape,
    })
}

/// Windows and bands of a channel.
#[derive(Clone)]
struct Layout {
    is_short: bool,
    /// Windows in each group.
    groups: Vec<usize>,
    band_count: usize,
}

struct Parser<'a> {
    bits: BitReader<'a>,
    config: Config,
}

impl Parser<'_> {
    fn pair(&mut self) -> Checked {
        const MASK_FOR_EACH_BAND: u32 = 1;
        const RESERVED_MASK: u32 = 3;
        let shared = if self.bits.flag() {
            let layout = self.layout(true)?;
            match self.bits.read(2) {
                MASK_FOR_EACH_BAND => self.bits.skip((layout.groups.len() * layout.band_count) as u32),
                RESERVED_MASK => return Err("AAC packet: reserved kind of stereo"),
                _ => {}
            }
            Some(layout)
        } else {
            None
        };
        self.channel(shared.as_ref())?;
        self.channel(shared.as_ref())?;
        Ok(())
    }

    /// `individual_channel_stream`. Returns the books of all bands.
    fn channel(&mut self, shared: Option<&Layout>) -> Checked<Vec<u8>> {
        let gain = self.bits.read(8);
        let layout = match shared {
            Some(layout) => layout.clone(),
            None => self.layout(false)?,
        };
        let books = self.sections(&layout)?;
        self.scale_factors(gain, &books)?;
        if self.bits.flag() {
            self.pulses(&layout)?;
        }
        if self.bits.flag() {
            self.noise_shaping(&layout)?;
        }
        if self.bits.flag() {
            return Err("AAC packet: gain control, which the profile does not have");
        }
        self.spectrum(&layout, &books)?;
        Ok(books)
    }

    /// `ics_info`
    fn layout(&mut self, is_pair: bool) -> Checked<Layout> {
        self.bits.skip(1);
        let is_short = self.bits.read(2) == EIGHT_SHORT;
        self.bits.skip(1);
        let mut groups = vec![1];
        let band_count;
        if is_short {
            band_count = self.bits.read(4) as usize;
            for _ in 1..SHORT_WINDOWS {
                match groups.last_mut() {
                    Some(windows) if self.bits.flag() => *windows += 1,
                    _ => groups.push(1),
                }
            }
        } else {
            band_count = self.bits.read(6) as usize;
        }
        if band_count > self.edges(is_short).len() - 1 {
            return Err("AAC packet: more bands than there are");
        }
        if !is_short && self.bits.flag() {
            self.prediction(band_count, is_pair)?;
        }
        Ok(Layout {
            is_short,
            groups,
            band_count,
        })
    }

    const fn edges(&self, is_short: bool) -> &'static [u16] {
        if is_short {
            self.config.bands.1
        } else {
            self.config.bands.0
        }
    }

    fn prediction(&mut self, band_count: usize, is_pair: bool) -> Checked {
        const LONG_TERM_BANDS: usize = 40;
        match self.config.profile {
            Profile::LowComplexity => Err("AAC packet: prediction, which the profile does not have"),
            Profile::Main => {
                if self.bits.flag() {
                    self.bits.skip(5);
                }
                let predicted = self.config.predicted_bands().min(band_count);
                self.bits.skip(predicted as u32);
                Ok(())
            }
            Profile::LongTermPrediction => {
                for _ in 0..=usize::from(is_pair) {
                    if self.bits.flag() {
                        self.bits.skip(11 + 3 + band_count.min(LONG_TERM_BANDS) as u32);
                    }
                }
                Ok(())
            }
        }
    }

    /// `section_data`
    fn sections(&mut self, layout: &Layout) -> Checked<Vec<u8>> {
        let length_bits = if layout.is_short { 3 } else { 5 };
        let escape = (1 << length_bits) - 1;
        let mut books = Vec::with_capacity(layout.groups.len() * layout.band_count);
        for group in 1..=layout.groups.len() {
            let end = group * layout.band_count;
            while books.len() < end {
                let book = self.bits.read(4) as u8;
                if book == RESERVED_BOOK {
                    return Err("AAC packet: reserved code book");
                }
                let mut length = 0;
                loop {
                    let step = self.bits.read(length_bits) as usize;
                    length += step;
                    if step != escape || length > layout.band_count {
                        break;
                    }
                }
                if books.len() + length > end {
                    return Err("AAC packet: section longer than its group");
                }
                if self.bits.is_overread() {
                    return Err(CUT);
                }
                books.resize(books.len() + length, book);
            }
        }
        Ok(books)
    }

    fn scale_factor_step(&mut self) -> Checked<i32> {
        const ZERO_STEP: i32 = 60;
        let index = CODES
            .scale_factors
            .read(&mut self.bits)
            .ok_or("AAC packet: scale factor")?;
        Ok(i32::from(index) - ZERO_STEP)
    }

    /// `scale_factor_data`
    fn scale_factors(&mut self, gain: u32, books: &[u8]) -> Checked {
        const FIRST_NOISE_BITS: u32 = 9;
        let mut factor = gain as i32;
        let mut has_noise = false;
        for book in books {
            match *book {
                ZERO_BOOK => {}
                NOISE_BOOK if !has_noise => {
                    has_noise = true;
                    self.bits.skip(FIRST_NOISE_BITS);
                }
                book => {
                    let step = self.scale_factor_step()?;
                    if book <= ESCAPE_BOOK {
                        factor += step;
                        if !(0..=i32::from(u8::MAX)).contains(&factor) {
                            return Err("AAC packet: scale factor out of range");
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// `pulse_data`
    fn pulses(&mut self, layout: &Layout) -> Checked {
        if layout.is_short {
            return Err("AAC packet: pulses in short windows");
        }
        let count = self.bits.read(2) + 1;
        let first_band = self.bits.read(6) as usize;
        let edges = self.edges(false);
        let mut position = edges
            .get(first_band)
            .map(|&edge| usize::from(edge))
            .ok_or("AAC packet: pulse outside the spectrum")?;
        for _ in 0..count {
            position += self.bits.read(5) as usize;
            self.bits.skip(4);
        }
        if position >= FRAME_LENGTH {
            return Err("AAC packet: pulse outside the spectrum");
        }
        Ok(())
    }

    /// `tns_data`
    fn noise_shaping(&mut self, layout: &Layout) -> Checked {
        const LONGEST_SHORT_FILTER: u32 = 7;
        const LONGEST_FILTER: u32 = 12;
        const LONGEST_MAIN_FILTER: u32 = 20;
        let (windows, count_bits, length_bits, order_bits, longest) = if layout.is_short {
            (SHORT_WINDOWS, 1, 4, 3, LONGEST_SHORT_FILTER)
        } else if self.config.profile == Profile::Main {
            (1, 2, 6, 5, LONGEST_MAIN_FILTER)
        } else {
            (1, 2, 6, 5, LONGEST_FILTER)
        };
        for _ in 0..windows {
            let filters = self.bits.read(count_bits);
            if filters == 0 {
                continue;
            }
            let resolution = 3 + self.bits.read(1);
            for _ in 0..filters {
                self.bits.skip(length_bits);
                let order = self.bits.read(order_bits);
                if order > longest {
                    return Err("AAC packet: noise shaping filter too long");
                }
                if order > 0 {
                    self.bits.skip(1);
                    let compression = self.bits.read(1);
                    self.bits.skip(order * (resolution - compression));
                }
            }
        }
        Ok(())
    }

    /// `spectral_data`
    fn spectrum(&mut self, layout: &Layout, books: &[u8]) -> Checked {
        let edges = self.edges(layout.is_short);
        let mut books = books.iter();
        for windows in &layout.groups {
            for (&book, (start, end)) in books
                .by_ref()
                .take(layout.band_count)
                .zip(iter::zip(edges, edges.iter().skip(1)))
            {
                if book == ZERO_BOOK || book >= NOISE_BOOK {
                    continue;
                }
                let width = usize::from(end - start);
                let values = if book < FIRST_PAIR_BOOK { 4 } else { 2 };
                self.values(book, windows * width / values)?;
            }
        }
        if self.bits.is_overread() {
            return Err(CUT);
        }
        Ok(())
    }

    fn values(&mut self, book: u8, count: usize) -> Checked {
        const LONGEST_ESCAPE: u32 = 8;
        let codes = usize::from(book)
            .checked_sub(1)
            .and_then(|index| CODES.spectral.get(index));
        let codes = codes.ok_or("AAC packet: reserved code book")?;
        for _ in 0..count {
            let tail = codes.read(&mut self.bits).ok_or("AAC packet: code of the spectrum")?;
            self.bits.skip(u32::from(tail.signs));
            for _ in 0..tail.escapes {
                let mut length = 0;
                while self.bits.flag() {
                    length += 1;
                    if length > LONGEST_ESCAPE {
                        return Err("AAC packet: value too large");
                    }
                }
                self.bits.skip(length + 4);
            }
        }
        Ok(())
    }

    /// `coupling_channel_element`
    fn coupling(&mut self) -> Checked {
        self.bits.skip(4);
        let is_independent = self.bits.flag();
        let mut lists = 0;
        for _ in 0..=self.bits.read(3) {
            lists += 1;
            let is_pair = self.bits.flag();
            self.bits.skip(4);
            if is_pair {
                let both = self.bits.read(2);
                lists += u32::from(both == 3);
            }
        }
        self.bits.skip(1 + 1 + 2);
        let books = self.channel(None)?;
        for _ in 1..lists {
            if is_independent || self.bits.flag() {
                self.scale_factor_step()?;
            } else {
                for _ in books.iter().filter(|&&book| book != ZERO_BOOK) {
                    self.scale_factor_step()?;
                }
            }
        }
        Ok(())
    }

    const fn align(&mut self) {
        self.bits
            .skip((self.bits.position().next_multiple_of(8) - self.bits.position()) as u32);
    }

    /// `data_stream_element`
    fn data(&mut self) {
        self.bits.skip(4);
        let is_aligned = self.bits.flag();
        let mut count = self.bits.read(8);
        if count == u32::from(u8::MAX) {
            count += self.bits.read(8);
        }
        if is_aligned {
            self.align();
        }
        self.bits.skip(count * 8);
    }

    /// `program_config_element`
    fn program(&mut self) {
        self.bits.skip(4 + 2 + 4);
        let channels = self.bits.read(4) + self.bits.read(4) + self.bits.read(4);
        let low_frequency = self.bits.read(2);
        let data = self.bits.read(3);
        let coupling = self.bits.read(4);
        for length in [4, 4, 3] {
            if self.bits.flag() {
                self.bits.skip(length);
            }
        }
        self.bits.skip((channels + coupling) * 5 + (low_frequency + data) * 4);
        self.align();
        let comment = self.bits.read(8);
        self.bits.skip(comment * 8);
    }

    /// `fill_element`, which hides the data of band replication.
    fn fill(&mut self) {
        const ESCAPE: u32 = 15;
        let mut count = self.bits.read(4);
        if count == ESCAPE {
            count = count + self.bits.read(8) - 1;
        }
        self.bits.skip(count * 8);
    }
}

#[cfg(test)]
mod tests;
