//! Syntax of AAC packets, `raw_data_block` of ISO/IEC 14496-3 section 4.4.2. Nothing is decoded, but every code is read,
//! so damage shows as an impossible value or as a packet that ends in the wrong place.

use std::{iter, sync::LazyLock};

use super::aac_tables::{BANDS, LENGTH_SHIFT, SCALE_FACTORS, SPECTRAL};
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Profile {
    Main,
    LowComplexity,
    LongTermPrediction,
}

/// The parts of an `AudioSpecificConfig` that the syntax depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Config {
    profile: Profile,
    bands: (&'static [u16], &'static [u16]),
}

impl Config {
    /// `None` for the kinds of AAC that have another syntax.
    pub(super) fn parse(config: &[u8]) -> Option<Self> {
        const MAIN: u32 = 1;
        const LOW_COMPLEXITY: u32 = 2;
        const LONG_TERM_PREDICTION: u32 = 4;
        const BAND_REPLICATION: u32 = 5;
        const PARAMETRIC_STEREO: u32 = 29;
        let mut bits = BitReader::new(config);
        let mut kind = object_type(&mut bits);
        let bands = sampling_bands(&mut bits)?;
        bits.skip(4);
        if matches!(kind, BAND_REPLICATION | PARAMETRIC_STEREO) {
            sampling_bands(&mut bits)?;
            kind = object_type(&mut bits);
        }
        let has_short_frames = bits.flag();
        let profile = match kind {
            MAIN => Profile::Main,
            LOW_COMPLEXITY => Profile::LowComplexity,
            LONG_TERM_PREDICTION => Profile::LongTermPrediction,
            _ => return None,
        };
        (!has_short_frames && !bits.is_overread()).then_some(Self { profile, bands })
    }
}

impl Config {
    /// From the profile and the index of the sampling frequency in the header of a frame.
    pub(super) fn of_adts(profile: u8, frequency: u8) -> Option<Self> {
        let profile = match profile {
            0 => Profile::Main,
            1 => Profile::LowComplexity,
            3 => Profile::LongTermPrediction,
            _ => return None,
        };
        let bands = *BANDS.get(usize::from(frequency))?;
        Some(Self { profile, bands })
    }
}

fn object_type(bits: &mut BitReader<'_>) -> u32 {
    const ESCAPE: u32 = 31;
    match bits.read(5) {
        ESCAPE => ESCAPE + 1 + bits.read(6),
        kind => kind,
    }
}

fn sampling_bands(bits: &mut BitReader<'_>) -> Option<(&'static [u16], &'static [u16])> {
    const EXPLICIT: u32 = 15;
    /// Lowest rates that the tables of each index serve, table 4.82.
    const LOWEST: [u32; 11] = [
        92017, 75132, 55426, 46009, 37566, 27713, 23004, 18783, 13856, 11502, 9391,
    ];
    let index = match bits.read(4) {
        EXPLICIT => {
            let rate = bits.read(24);
            LOWEST.iter().position(|&lowest| rate >= lowest).unwrap_or(LOWEST.len())
        }
        index => index as usize,
    };
    BANDS.get(index).copied()
}

/// Reads a whole packet.
pub(super) fn check(config: &Config, packet: &[u8]) -> Checked {
    const SINGLE_CHANNEL: u32 = 0;
    const CHANNEL_PAIR: u32 = 1;
    const COUPLING: u32 = 2;
    const LOW_FREQUENCY: u32 = 3;
    const DATA: u32 = 4;
    const PROGRAM: u32 = 5;
    const FILL: u32 = 6;
    let mut parser = Parser {
        bits: BitReader::new(packet),
        config: *config,
    };
    loop {
        match parser.bits.read(3) {
            SINGLE_CHANNEL | LOW_FREQUENCY => {
                parser.bits.skip(4);
                parser.channel(None)?;
            }
            CHANNEL_PAIR => parser.pair()?,
            COUPLING => parser.coupling()?,
            DATA => parser.data(),
            PROGRAM => parser.program(),
            FILL => parser.fill(),
            _ => break,
        }
        if parser.bits.is_overread() {
            return Err(CUT);
        }
    }
    if parser.bits.is_overread() {
        return Err(CUT);
    }
    // the bits up to the next byte have no set value, and some programs fill packets up with zeros
    parser.align();
    if !parser.bits.is_rest_zero() {
        return Err("AAC packet: data behind its end");
    }
    Ok(())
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
        self.bits.skip(4);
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

impl Config {
    /// `PRED_SFB_MAX`, table 4.150, which goes by the sampling frequency.
    fn predicted_bands(&self) -> usize {
        const BANDS_BY_COUNT: [(usize, usize); 7] =
            [(41, 33), (47, 38), (49, 40), (51, 40), (43, 37), (40, 34), (0, 0)];
        const BANDS_AT_24000: usize = 41;
        let count = self.bands.0.len() - 1;
        if count == 47 && self.bands.1.len() - 1 == 15 {
            return BANDS_AT_24000;
        }
        let bands = BANDS_BY_COUNT.iter().find(|(bands, _)| *bands == count);
        bands.map_or(0, |&(_, predicted)| predicted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Low complexity, 44100 Hz, two channels.
    const CONFIG: [u8; 2] = [0x12, 0x10];

    /// A channel without any band.
    const SILENCE: [u8; 4] = [0b0000_0000, 0b0000_0000, 0, 0b0000_0111];

    #[test]
    fn configurations() {
        let config = Config::parse(&CONFIG).unwrap();
        assert_eq!((config.profile, config.bands.0.len()), (Profile::LowComplexity, 50));
        // HE-AAC, 22050 Hz with 44100 Hz after band replication
        let replicated = Config::parse(&[0x2B, 0x92, 0x08, 0]).unwrap();
        assert_eq!(
            (replicated.profile, replicated.bands.0.len()),
            (Profile::LowComplexity, 48)
        );
        // enhanced low delay
        assert_eq!(Config::parse(&[0xF8, 0xE8, 0x50, 0]), None);
        assert_eq!(Config::parse(&[]), None);
    }

    #[test]
    fn packets_end_with_their_last_element() {
        let config = Config::parse(&CONFIG).unwrap();
        // one channel: 7 bits of element, 8 of gain, 11 of layout, 3 flags, 3 for the end
        let packet = SILENCE;
        assert_eq!(check(&config, &packet), Ok(()));
        assert_eq!(check(&config, &[&packet[..], &[0, 0]].concat()), Ok(()));
        assert!(check(&config, &[&packet[..], &[1]].concat()).is_err());
        // an empty fill element before, and a set bit up to the next byte
        let padded = [0b1100_0000, 0, 0, 0, 0b0000_1111];
        assert_eq!(check(&config, &padded), Ok(()));
        assert!(check(&config, &[&padded[..], &[1]].concat()).is_err());
        assert_eq!(check(&config, &packet[..3]), Err(CUT));
        assert_eq!(check(&config, &[]), Err(CUT));
    }

    #[test]
    fn noise_ends_without_a_panic() {
        let mut state = 1_u32;
        let mut accepted = 0;
        for size in 0..2000 {
            let noise: Vec<u8> = (0..size % 700)
                .map(|_| {
                    state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
                    (state >> 16) as u8
                })
                .collect();
            let profiles = [Profile::Main, Profile::LowComplexity, Profile::LongTermPrediction];
            for profile in profiles {
                let config = Config {
                    profile,
                    bands: BANDS[size % BANDS.len()],
                };
                accepted += u32::from(check(&config, &noise).is_ok());
            }
        }
        assert!(accepted < 100, "{accepted}");
    }
}
