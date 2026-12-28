//! Frames of version 7 for new files: silent ones, and those whose levels count from a frame that is no longer in front of them.

#![expect(clippy::indexing_slicing, reason = "all indexes are those of arrays of fixed size")]

use alloc::{boxed::Box, vec::Vec};

use super::{
    CHANNELS, Fault, LENGTH_BITS,
    books::Books7,
    checked7,
    frame::{Bands, Level, Noise},
    header::{Form, Header7},
    rewrite::code_of,
    sv7::{self, LastLevels, PLAIN_LEVEL, PLAIN_LEVEL_BITS, Shape, read_level},
    tables::{OLD_LEVELS, OLD_QUANTIZERS},
};
use crate::{
    bits::{BitReader, BitWriter},
    codecs::synthesis::BANDS,
    error::Result,
};

const FIRST_LEVELS: LastLevels = [[Some(0); CHANNELS]; BANDS];

/// Follows the frames of a file. A frame is given with its length in front, from a bit of its first byte on, and may have other data behind it.
#[derive(Debug)]
pub(crate) struct Frames7 {
    form: Form,
    levels: LastLevels,
    /// As a decoder of the new file has them.
    written: LastLevels,
    /// Only a place for what nobody plays.
    bands: Box<Bands>,
}

/// Bits of a frame with its length in front, as that tells and as the content shows, which is `None` when it makes no sense.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Ends {
    pub(crate) told: usize,
    pub(crate) found: Option<usize>,
}

impl Ends {
    pub(crate) fn whole(self) -> Option<usize> {
        self.found.filter(|&found| found == self.told)
    }
}

impl Frames7 {
    pub(crate) fn new(header: &Header7) -> Result<Self> {
        Ok(Self {
            form: checked7(header)?,
            levels: FIRST_LEVELS,
            written: FIRST_LEVELS,
            bands: Box::default(),
        })
    }

    fn follow(&mut self, data: &[u8], skip: u32, levels: &mut LastLevels) -> Ends {
        let mut reader = BitReader::new(data);
        reader.bits(skip);
        let told = LENGTH_BITS as usize + reader.bits(LENGTH_BITS) as usize;
        let result = sv7::read(&mut reader, self.form, levels, &mut Noise::new(None), &mut self.bands);
        let is_there = result.is_ok() && !reader.is_overrun();
        Ends {
            told,
            found: is_there.then(|| reader.position() - skip as usize),
        }
    }

    /// The next frame. Only a whole one changes the levels, as in the decoder.
    pub(crate) fn read(&mut self, data: &[u8], skip: u32) -> Ends {
        let mut levels = self.levels;
        let ends = self.follow(data, skip, &mut levels);
        if ends.whole().is_some() {
            self.levels = levels;
        }
        ends
    }

    /// Bits of a whole frame that may lie here, whatever the levels in front of it are.
    pub(crate) fn matches(&mut self, data: &[u8], skip: u32) -> Option<usize> {
        self.follow(data, skip, &mut LastLevels::default()).whole()
    }

    /// The next frame without its length for the new file, where it sounds as in the old one, and its bits. `None` when it can stay as it is.
    pub(crate) fn rewrite(&mut self, data: &[u8], skip: u32) -> Result<Option<(Vec<u8>, usize)>, Fault> {
        let before = self.levels;
        let Some(end) = self.read(data, skip).whole() else {
            return Ok(None);
        };
        if before == self.written {
            self.written = self.levels;
            return Ok(None);
        }
        let end = end + skip as usize;
        let mut reader = BitReader::new(data);
        reader.bits(skip + LENGTH_BITS);
        // Goes on behind what the writer has.
        let mut behind = reader;
        let mut writer = BitWriter::default();
        let shape = Shape::read(&mut reader, self.form)?;
        for (band, channel) in shape.coded() {
            let (start, mut last) = (reader, before[band][channel]);
            let written = &mut self.written[band][channel];
            if last != *written {
                let mut first = start;
                let level = read_level(&mut first, Books7::get(), last)?;
                copy(&mut behind, start.position(), &mut writer);
                push_level(&mut writer, level, *written)?;
                behind = first;
            }
            shape.read_levels(&mut reader, (band, channel), &mut last)?;
            *written = last;
        }
        copy(&mut behind, end, &mut writer);
        Ok(Some((writer.bytes, writer.count)))
    }
}

fn copy(reader: &mut BitReader<'_>, end: usize, writer: &mut BitWriter) {
    const MOST: usize = 32;
    while reader.position() < end {
        let count = (end - reader.position()).min(MOST) as u32;
        writer.push(reader.bits(count) as u32, count);
    }
}

/// Written out when there is room for it, or else as a change.
fn push_level(writer: &mut BitWriter, level: Level, last: Level) -> Result<(), Fault> {
    let level = level.ok_or("a level of Musepack is not known")?;
    let code = |change: i32| {
        let change = i8::try_from(change).unwrap_or(i8::MAX);
        code_of(&OLD_LEVELS, change.cast_unsigned())
    };
    if let Some(plain) = u32::try_from(level).ok().filter(|plain| plain >> PLAIN_LEVEL_BITS == 0) {
        let (code, length) = code(PLAIN_LEVEL);
        writer.push(code, length);
        writer.push(plain, PLAIN_LEVEL_BITS);
        return Ok(());
    }
    let change = i32::from(level) - i32::from(last.unwrap_or(0));
    let (code, length) = code(change);
    if length == 0 || change == PLAIN_LEVEL {
        return Err("a level of Musepack cannot be written without the frame before");
    }
    writer.push(code, length);
    Ok(())
}

/// A frame without sound, without its length, and its bits.
pub(crate) fn silent_frame(form: Form) -> (Vec<u8>, usize) {
    let mut writer = BitWriter::default();
    writer.push(0, 4 * CHANNELS as u32);
    let (same, length) = code_of(&OLD_QUANTIZERS[..], 0);
    for _ in 0..usize::from(form.highest_band) * CHANNELS {
        writer.push(same, length);
    }
    (writer.bytes, writer.count)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codecs::musepack::{frame::NOISE, tables::OLD_SHARING};

    const HIGHEST_BAND: u8 = 1;
    const CONFIG: [u8; Header7::BYTES] = {
        let mut config = [0; Header7::BYTES];
        config[4] = 1;
        config[11] = HIGHEST_BAND;
        config
    };

    fn with_length((content, bits): &(Vec<u8>, usize)) -> Vec<u8> {
        let mut writer = BitWriter::default();
        writer.push(*bits as u32, LENGTH_BITS);
        copy(&mut BitReader::new(content), *bits, &mut writer);
        writer.bytes
    }

    /// Noise in band 1 of the first channel, whose level is changed by `change` for the whole frame.
    fn noise(change: i8) -> Vec<u8> {
        let mut writer = BitWriter::default();
        writer.push(0, 8);
        for (table, value) in [
            (&OLD_QUANTIZERS[..], NOISE as i8),
            (&OLD_QUANTIZERS[..], 0),
            (&OLD_SHARING[..], 3),
            (&OLD_LEVELS[..], change),
        ] {
            let (code, length) = code_of(table, value.cast_unsigned());
            writer.push(code, length);
        }
        with_length(&(writer.bytes, writer.count))
    }

    fn frames() -> Frames7 {
        Frames7::new(&Header7::parse(&CONFIG, 0).unwrap()).unwrap()
    }

    #[test]
    fn a_silent_frame_is_whole() {
        let mut frames = frames();
        let silence = silent_frame(frames.form);
        let data = with_length(&silence);
        assert_eq!(frames.read(&data, 0).whole(), Some(LENGTH_BITS as usize + silence.1));
        assert_eq!(frames.levels, FIRST_LEVELS);
    }

    #[test]
    fn the_first_level_of_a_cut_is_written_out() {
        let mut old = frames();
        assert!(old.read(&noise(7), 0).whole().is_some());
        let second = noise(-2);
        assert!(old.matches(&second, 0).is_some());
        let rewritten = old.rewrite(&second, 0).unwrap().unwrap();
        let mut new = frames();
        assert!(new.read(&with_length(&rewritten), 0).whole().is_some());
        assert_eq!(new.levels[1][0], Some(5));
        assert_eq!(new.levels, old.levels);
        // From here on both have the same levels.
        assert!(old.rewrite(&noise(1), 0).unwrap().is_none());
    }

    #[test]
    fn a_frame_of_another_length_is_not_whole() {
        let mut frames = frames();
        let mut data = noise(3);
        data[2] ^= 0x10;
        assert!(frames.read(&data, 0).whole().is_none());
        assert_eq!(frames.levels, FIRST_LEVELS);
    }
}
