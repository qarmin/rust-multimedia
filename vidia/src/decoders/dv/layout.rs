//! What a frame consists of and where its blocks are: SMPTE ST 314 clauses 4 and 5.1. The Baseline of home video, IEC
//! 61834, differs only in 4:2:0 for 50 fields. High definition is in `high.rs`.

use crate::decoders::{
    common::{
        dv::is_frame,
        media::{Chroma, PixelAspect, Scanning},
    },
    dv::{high::Kind, segment::Coding},
};

pub(crate) const DIF_BLOCK: usize = 80;
const DIF_BLOCKS: usize = 150;
/// Bytes of one of the ten or twelve parts of a frame.
pub(crate) const SEQUENCE: usize = DIF_BLOCK * DIF_BLOCKS;
/// In front of the first one with sound.
const BLOCKS_BEFORE_SOUND: usize = 6;
/// One with sound and fifteen with pictures alternate.
const VIDEO_RUN: usize = 15;
const WIDTH: usize = 720;

/// Each segment has a macroblock from each of the five columns of super blocks.
pub(crate) const SEGMENT: usize = 5;
pub(crate) const SEGMENTS_IN_SEQUENCE: usize = 27;
/// Column of super blocks of each macroblock of a segment, and how many rows further down it is.
pub(crate) const COLUMNS: [usize; SEGMENT] = [2, 1, 3, 0, 4];
pub(crate) const ROWS_DOWN: [usize; SEGMENT] = [2, 6, 8, 0, 4];

/// What the first blocks of a frame tell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Description {
    /// Bytes of the frame, sound included.
    pub size: usize,
    pub width: u32,
    pub height: u32,
    pub chroma: Chroma,
    /// Numerator and denominator of the frames in a second.
    pub rate: (u32, u32),
    pub scanning: Scanning,
    /// `None` when the frame does not tell its shape.
    pub pixel_aspect: Option<PixelAspect>,
    pub(crate) high: Option<Kind>,
}

/// Why a frame cannot be described.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoDescription {
    /// It does not begin like one.
    NotDv,
    /// The number of its format is reserved, or stands for the 1035 lines of early high definition.
    UnknownFormat,
}

impl Description {
    /// `data` begins with a frame; of the first of its parts everything should be there.
    pub fn read(data: &[u8]) -> Result<Self, NoDescription> {
        const LINES_FLAG: u8 = 0x80;
        const FIELDS_FLAG: u8 = 0x20;
        const APPLICATION: u8 = 7;
        const FORMAT: u8 = 0x1F;
        const FORMAT_422: u8 = 4;
        /// From here on the numbers are those of SMPTE ST 370.
        const FIRST_HIGH: u8 = 0x14;
        const FORMAT_1080: u8 = 0x14;
        const FORMAT_720: u8 = 0x18;
        /// Reserved in the header, so always there unless it is damaged.
        const RESERVED: u8 = 0x3F;
        let &[_, _, _, flags, application, ..] = data else {
            return Err(NoDescription::NotDv);
        };
        if !is_frame(data) {
            return Err(NoDescription::NotDv);
        }
        let source = pack(data, PackKind::Source).map(|pack| pack[2]);
        let is_50 = match source {
            Some(source) if flags & RESERVED != RESERVED => source & FIELDS_FLAG != 0,
            _ => flags & LINES_FLAG != 0,
        };
        let format = source.map_or(0, |source| source & FORMAT);
        match format {
            FORMAT_1080 => return Ok(Self::of_1080(data, is_50)),
            FORMAT_720 => return Ok(Self::of_720(data, is_50)),
            FIRST_HIGH.. if format != FORMAT => return Err(NoDescription::UnknownFormat),
            _ => {}
        }
        let channels = if format == FORMAT_422 { 2 } else { 1 };
        // the numbers of the application are zero in recordings of home video
        let chroma = match (channels, is_50) {
            (2, _) => Chroma::Yuv422,
            (_, true) if application & APPLICATION == 0 => Chroma::Yuv420,
            _ => Chroma::Yuv411,
        };
        Ok(Self {
            size: if is_50 { 12 } else { 10 } * SEQUENCE * channels,
            width: WIDTH as u32,
            height: if is_50 { 576 } else { 480 },
            chroma,
            rate: if is_50 { (25, 1) } else { (30_000, 1001) },
            scanning: scanning(data),
            pixel_aspect: pixel_aspect(data, is_50),
            high: None,
        })
    }

    fn of_1080(data: &[u8], is_50: bool) -> Self {
        const CHANNELS: usize = 4;
        let (width, rate, aspect) = if is_50 {
            (1440, (25, 1), (4, 3))
        } else {
            (1280, (30_000, 1001), (3, 2))
        };
        let first_field_first = pack(data, PackKind::Control).map(|pack| pack[2] & FIRST_FIELD_FIRST != 0);
        Self {
            size: if is_50 { 12 } else { 10 } * SEQUENCE * CHANNELS,
            width,
            height: 1080,
            chroma: Chroma::Yuv422,
            rate,
            // the first field has the even lines here
            scanning: Scanning::Interlaced {
                top_first: first_field_first,
            },
            pixel_aspect: PixelAspect::new(aspect.0, aspect.1),
            high: Some(if is_50 { Kind::Of1080And50 } else { Kind::Of1080And60 }),
        }
    }

    /// Four channels have two pictures, which files keep as frames of their own.
    fn of_720(data: &[u8], is_50: bool) -> Self {
        const CHANNELS: usize = 2;
        const IS_FIRST: u8 = 4;
        Self {
            size: if is_50 { 12 } else { 10 } * SEQUENCE * CHANNELS,
            width: 960,
            height: 720,
            chroma: Chroma::Yuv422,
            rate: if is_50 { (50, 1) } else { (60_000, 1001) },
            scanning: Scanning::Progressive,
            pixel_aspect: PixelAspect::new(4, 3),
            high: Some(Kind::Of720 {
                is_second: data[1] & IS_FIRST == 0,
            }),
        }
    }
}

/// Of the third byte of a control pack.
const FIRST_FIELD_FIRST: u8 = 0x40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PackKind {
    Source = 0x60,
    Control = 0x61,
}

/// The bytes behind the kind of the first pack with auxiliary data of this kind.
fn pack(data: &[u8], kind: PackKind) -> Option<[u8; 4]> {
    const BLOCKS: std::ops::Range<usize> = 3..6;
    const FIRST_PACK: usize = 3;
    const PACK: usize = 5;
    // even and odd parts have them in other places
    let blocks = (0..2).flat_map(|part| BLOCKS.map(move |block| part * SEQUENCE + block * DIF_BLOCK));
    blocks
        .filter_map(|start| data.get(start..start + DIF_BLOCK))
        .flat_map(|block| block[FIRST_PACK..].as_chunks::<PACK>().0)
        .find_map(|&[found, ref rest @ ..]| (found == kind as u8).then_some(*rest))
}

fn scanning(data: &[u8]) -> Scanning {
    const INTERLACED: u8 = 0x10;
    match pack(data, PackKind::Control) {
        Some([_, _, flags, _]) if flags & INTERLACED == 0 => Scanning::Progressive,
        // the first field has the odd lines
        Some([_, _, flags, _]) => Scanning::Interlaced {
            top_first: Some(flags & FIRST_FIELD_FIRST == 0),
        },
        None => Scanning::Interlaced { top_first: Some(false) },
    }
}

fn pixel_aspect(data: &[u8], is_50: bool) -> Option<PixelAspect> {
    const SHAPE: u8 = 7;
    const NARROW: u8 = 0;
    /// Wide pictures that fill the frame, in professional recordings and in those of home video.
    const WIDE: [u8; 2] = [2, 7];
    let shape = pack(data, PackKind::Control)?[1] & SHAPE;
    let (width, height) = match (shape, is_50) {
        (NARROW, true) => (16, 15),
        (NARROW, false) => (8, 9),
        (_, true) if WIDE.contains(&shape) => (64, 45),
        (_, false) if WIDE.contains(&shape) => (32, 27),
        _ => return None,
    };
    PixelAspect::new(width, height)
}

/// Whether the block has the number that belongs to its place, so that nothing was lost in front of it. The
/// kind in the first byte is not always right.
pub(crate) const fn is_video_block(block: &[u8], sequence: usize, number: usize) -> bool {
    matches!(block, [_, second, third, ..] if *second as usize >> 4 == sequence && *third as usize == number)
}

/// Byte of the video block with this number within its part of a frame.
pub(crate) const fn video_block(number: usize) -> usize {
    (BLOCKS_BEFORE_SOUND + number + number / VIDEO_RUN + 1) * DIF_BLOCK
}

/// How the four blocks of luma lie, or the two there are in 4:2:2 with 50 Mbit/s.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Arrangement {
    Row,
    Square,
    /// A square at the right edge in 4:1:1, where only half of the columns of an ordinary macroblock are left.
    Narrow,
}

/// Where the blocks of a macroblock go.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Position {
    /// First sample of the luma.
    pub(crate) x: usize,
    pub(crate) y: usize,
    pub(crate) arrangement: Arrangement,
}

/// How frames of one kind are divided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Layout {
    pub(crate) chroma: Chroma,
    /// Parts of a frame in each channel.
    pub(crate) sequences: usize,
    pub(crate) channels: usize,
    pub(crate) high: Option<Kind>,
}

impl Layout {
    pub(crate) fn of(description: &Description) -> Self {
        let channels = match description.high {
            Some(Kind::Of1080And60 | Kind::Of1080And50) => 4,
            _ if description.chroma == Chroma::Yuv422 => 2,
            _ => 1,
        };
        Self {
            chroma: description.chroma,
            sequences: description.size / SEQUENCE / channels,
            channels,
            high: description.high,
        }
    }

    pub(crate) const fn coding(&self) -> Coding {
        match self.high {
            Some(kind) => Coding::EightBlocks(kind),
            None if self.channels == 1 => Coding::SixBlocks,
            None => Coding::FourBlocks,
        }
    }

    /// Place of a macroblock by the part of the frame that it is in, the number of its segment there and its own
    /// number in that; `None` for parts that stay empty.
    pub(crate) fn position(&self, part: usize, segment: usize, macroblock: usize) -> Option<Position> {
        let (channel, sequence) = (part / self.sequences, part % self.sequences);
        if let Some(high) = self.high {
            return high.position(channel, sequence, segment, macroblock);
        }
        let row = (sequence + ROWS_DOWN[macroblock]) % self.sequences * self.channels + channel;
        let column = COLUMNS[macroblock];
        Some(if self.chroma == Chroma::Yuv411 {
            position_in_411(row, column, segment)
        } else {
            const ROWS: usize = 3;
            const ACROSS: usize = 9;
            const SIDE: usize = 16;
            let (across, step) = (segment / ROWS, segment % ROWS);
            let down = if across % 2 == 1 { ROWS - 1 - step } else { step };
            let (height, arrangement) = if self.chroma == Chroma::Yuv420 {
                (SIDE, Arrangement::Square)
            } else {
                (SIDE / 2, Arrangement::Row)
            };
            Position {
                x: (column * ACROSS + across) * SIDE,
                y: (row * ROWS + down) * height,
                arrangement,
            }
        })
    }
}

/// Figure 26: super blocks are four and a half macroblocks wide.
fn position_in_411(row: usize, column: usize, segment: usize) -> Position {
    const ROWS: usize = 6;
    const HALF: usize = ROWS / 2;
    const WIDE: usize = 32;
    const HEIGHT: usize = 8;
    const LAST_COLUMN: usize = 4;
    // super blocks with an odd number begin with the lower half of the column that the one before ends with
    let place = if column % 2 == 1 { segment + HALF } else { segment };
    let (across, step) = (place / ROWS, place % ROWS);
    let first = column / 2 * 9 + if column % 2 == 1 { 4 } else { 0 };
    let is_narrow = column == LAST_COLUMN && across == LAST_COLUMN;
    let down = if is_narrow {
        2 * step
    } else if across % 2 == 1 {
        ROWS - 1 - step
    } else {
        step
    };
    Position {
        x: (first + across) * WIDE,
        y: (row * ROWS + down) * HEIGHT,
        arrangement: if is_narrow {
            Arrangement::Narrow
        } else {
            Arrangement::Row
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macroblocks_cover_the_picture_once() {
        for (chroma, sequences, channels, height) in [
            (Chroma::Yuv411, 10, 1, 480),
            (Chroma::Yuv411, 12, 1, 576),
            (Chroma::Yuv420, 12, 1, 576),
            (Chroma::Yuv422, 10, 2, 480),
            (Chroma::Yuv422, 12, 2, 576),
        ] {
            let layout = Layout {
                chroma,
                sequences,
                channels,
                high: None,
            };
            let size = |position: &Position| match (chroma, position.arrangement) {
                (Chroma::Yuv411, Arrangement::Row) => (32, 8),
                (Chroma::Yuv422, _) => (16, 8),
                _ => (16, 16),
            };
            let mut covered = vec![0_u8; WIDTH * height];
            for part in 0..sequences * channels {
                for segment in 0..SEGMENTS_IN_SEQUENCE {
                    for macroblock in 0..SEGMENT {
                        let position = layout.position(part, segment, macroblock).unwrap();
                        let (width, lines) = size(&position);
                        for y in position.y..position.y + lines {
                            for sample in &mut covered[y * WIDTH + position.x..][..width] {
                                *sample += 1;
                            }
                        }
                    }
                }
            }
            assert!(covered.iter().all(|&count| count == 1), "{chroma:?} {sequences}");
        }
    }

    #[test]
    fn super_blocks_go_up_and_down() {
        let at = |column, segment| {
            let Position { x, y, .. } = position_in_411(0, column, segment);
            (x / 32, y / 8)
        };
        assert_eq!(
            [at(0, 5), at(0, 6), at(0, 23), at(0, 24)],
            [(0, 5), (1, 5), (3, 0), (4, 0)]
        );
        assert_eq!(
            [at(1, 0), at(1, 3), at(1, 8), at(1, 26)],
            [(4, 3), (5, 5), (5, 0), (8, 5)]
        );
        assert_eq!([at(4, 23), at(4, 24), at(4, 26)], [(21, 0), (22, 0), (22, 4)]);
    }

    #[test]
    fn sound_lies_between_the_video_blocks() {
        assert_eq!(video_block(0), 7 * DIF_BLOCK);
        assert_eq!(video_block(15), 23 * DIF_BLOCK);
        assert_eq!(video_block(134), 149 * DIF_BLOCK);
    }
}
