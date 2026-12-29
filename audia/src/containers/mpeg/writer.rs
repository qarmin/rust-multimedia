//! Writes frames that exist already into a new file, in front of them a description that fits.

use alloc::vec::Vec;

use super::info::{CONSTANT, DELAY_PLACE, Gapless, Layout, StreamInfo, TABLE_BYTES, VARIABLE};
use crate::{
    codecs::mpeg::header::{FrameHeader, Layer},
    crc::Crc16,
    error::Result,
    output::Output,
};

/// Fields behind the name of the encoder.
const MUSIC_BYTES_PLACE: usize = 28;
const MUSIC_CHECKSUM_PLACE: usize = 32;
const OWN_CHECKSUM_PLACE: usize = 34;

pub(crate) struct MpegWriter<'w> {
    out: Output<'w>,
    description: Option<Description>,
    frames: u64,
    /// With the description.
    bytes: u64,
    /// Of the first frame.
    bit_rate: Option<u32>,
    is_variable: bool,
    places: Places,
    /// Of everything behind the description.
    checksum: LameChecksum,
}

/// The frame that describes the file.
struct Description {
    offset: u64,
    frame: Vec<u8>,
    layout: Layout,
    /// Place of its name, which tells whether all frames have the same bit rate. `None` when the old file told it.
    name: Option<usize>,
}

impl<'w> MpegWriter<'w> {
    /// `description` is the first frame of the old file when it has no sound.
    pub(crate) fn new(out: Output<'w>, description: Option<&[u8]>) -> Result<Self> {
        let description = description.and_then(as_xing);
        let description = description.map(|(frame, layout)| Description {
            offset: 0,
            frame,
            layout,
            name: None,
        });
        Self::starting_with(out, description)
    }

    /// Like [`Self::new`], but makes a description when the old one is missing or cannot tell how much of both ends is not to be played. `first` is the header of the first frame.
    #[cfg(feature = "cut")]
    pub(crate) fn with_gapless(out: Output<'w>, description: Option<&[u8]>, first: &[u8]) -> Result<Self> {
        let old = description.and_then(as_xing);
        let old = old.filter(|(_, layout)| layout.encoder.is_some() && layout.frames.is_some());
        let description = match old {
            Some((frame, layout)) => Some(Description {
                offset: 0,
                frame,
                layout,
                name: None,
            }),
            None => new_description(first),
        };
        Self::starting_with(out, description)
    }

    fn starting_with(mut out: Output<'w>, mut description: Option<Description>) -> Result<Self> {
        if let Some(description) = &mut description {
            description.offset = out.position()?;
            out.write(&description.frame)?;
        }
        Ok(Self {
            out,
            frames: 0,
            bytes: description
                .as_ref()
                .map_or(0, |description| description.frame.len() as u64),
            description,
            bit_rate: None,
            is_variable: false,
            places: Places::default(),
            checksum: LameChecksum::default(),
        })
    }

    /// Whether the new file can tell how much of both ends is not to be played.
    #[cfg(feature = "cut")]
    pub(crate) const fn has_gapless(&self) -> bool {
        matches!(&self.description, Some(description) if description.layout.encoder.is_some())
    }

    pub(crate) fn write_frame(&mut self, frame: &[u8]) -> Result<()> {
        if let Some(rate) = FrameHeader::parse(frame).map(FrameHeader::bit_rate) {
            self.is_variable |= *self.bit_rate.get_or_insert(rate) != rate;
        }
        self.places.add(self.frames, self.bytes);
        self.frames += 1;
        self.write_other(frame)
    }

    /// Appends what stands between frames, such as tags.
    pub(crate) fn write_other(&mut self, data: &[u8]) -> Result<()> {
        self.bytes += data.len() as u64;
        self.checksum.update(data);
        self.out.write(data)
    }

    /// Completes the description and returns the output, which stands behind the last frame. `gapless` is only written when the old file has such numbers, too.
    pub(crate) fn finish(mut self, gapless: Option<Gapless>) -> Result<Output<'w>> {
        let Some(description) = self.description else {
            return Ok(self.out);
        };
        let Description {
            offset,
            mut frame,
            layout,
            name,
        } = description;
        if name.is_some() && self.is_variable {
            set(&mut frame, name, VARIABLE);
        }
        let bytes = u32::try_from(self.bytes).unwrap_or(u32::MAX).to_be_bytes();
        let frames = u32::try_from(self.frames).unwrap_or(u32::MAX).to_be_bytes();
        set(&mut frame, layout.frames, &frames);
        set(&mut frame, layout.bytes, &bytes);
        set(&mut frame, layout.table, &self.places.table(self.frames, self.bytes));
        if let (Some(encoder), Some(gapless)) = (layout.encoder, gapless) {
            set(&mut frame, Some(encoder + DELAY_PLACE), &gapless.to_bytes());
            set(&mut frame, Some(encoder + MUSIC_BYTES_PLACE), &bytes);
            set(
                &mut frame,
                Some(encoder + MUSIC_CHECKSUM_PLACE),
                &self.checksum.to_bytes(),
            );
            let place = encoder + OWN_CHECKSUM_PLACE;
            let mut own = LameChecksum::default();
            own.update(frame.get(..place).unwrap_or_default());
            set(&mut frame, Some(place), &own.to_bytes());
        }
        self.out.overwrite(offset, &frame)?;
        Ok(self.out)
    }
}

/// The description of a file that lost its end, when it told more than the frames behind it, which have these sizes. `None` for one that is right, and for a frame that describes nothing.
#[cfg(feature = "avi")]
pub(crate) fn shortened(description: &[u8], sizes: impl Iterator<Item = u64>) -> Option<Vec<u8>> {
    let told = StreamInfo::parse(description)?.frames?;
    let (mut frame, layout) = as_xing(description)?;
    let mut places = Places::default();
    let (mut frames, mut bytes) = (0, frame.len() as u64);
    for size in sizes {
        places.add(frames, bytes);
        frames += 1;
        bytes += size;
    }
    if frames >= u64::from(told) {
        return None;
    }
    set(&mut frame, layout.frames, &(frames as u32).to_be_bytes());
    set(
        &mut frame,
        layout.bytes,
        &u32::try_from(bytes).unwrap_or(u32::MAX).to_be_bytes(),
    );
    set(&mut frame, layout.table, &places.table(frames, bytes));
    Some(frame)
}

fn set(frame: &mut [u8], place: Option<usize>, data: &[u8]) {
    if let Some(field) = place.and_then(|place| frame.get_mut(place..place + data.len())) {
        field.copy_from_slice(data);
    }
}

/// The description with places for all numbers. One of the form VBRI becomes one of the form Xing, `None` when it has no room.
fn as_xing(frame: &[u8]) -> Option<(Vec<u8>, Layout)> {
    const FRAMES_AND_BYTES: u32 = 3;
    const TABLE: u32 = 4;
    let mut frame = frame.to_vec();
    if let Some(layout) = StreamInfo::parse(&frame)?.layout {
        return Some((frame, layout));
    }
    let header = FrameHeader::parse(&frame)?;
    let place = FrameHeader::BYTES + header.side_info_bytes() + if header.has_crc { 2 } else { 0 };
    let room = frame.len().checked_sub(place + 16)?;
    let flags = FRAMES_AND_BYTES | if room >= TABLE_BYTES { TABLE } else { 0 };
    frame.get_mut(FrameHeader::BYTES..)?.fill(0);
    set(&mut frame, Some(place), b"Xing");
    set(&mut frame, Some(place + 4), &flags.to_be_bytes());
    let layout = StreamInfo::parse(&frame)?.layout?;
    Some((frame, layout))
}

/// The shortest frame like the first one that has room for all numbers, `None` for layers I and II, which no player looks at, and for frames of a free bit rate.
#[cfg(feature = "cut")]
fn new_description(first: &[u8]) -> Option<Description> {
    /// Numbers of frames and bytes, the table and the quality.
    const FLAGS: u32 = 0xf;
    /// Name, flags, the four numbers and what LAME adds.
    const BYTES: usize = 4 + 4 + 4 + 4 + TABLE_BYTES + 4 + 36;
    const FLAGS_PLACE: usize = 4;
    const ENCODER_PLACE: usize = BYTES - 36;
    /// The first four letters are what players look for before they believe the numbers.
    const ENCODER: &[u8; 9] = b"LAMEaudia";
    const NO_CHECKSUM: u8 = 1;
    const SAMPLE_RATE: u8 = 0x0c;
    const BIT_RATES: core::ops::Range<u8> = 1..15;
    let header = FrameHeader::parse(first).filter(|header| header.layer == Layer::III && !header.is_free_format())?;
    let &[sync, version, rates, channels] = first.first_chunk()?;
    let name = FrameHeader::BYTES + header.side_info_bytes();
    let (start, len) = BIT_RATES.into_iter().find_map(|index| {
        let start = [sync, version | NO_CHECKSUM, index << 4 | rates & SAMPLE_RATE, channels];
        let len = FrameHeader::parse(&start)?.frame_bytes(None)?;
        (len >= name + BYTES).then_some((start, len))
    })?;
    let mut frame = start.to_vec();
    frame.resize(len, 0);
    set(&mut frame, Some(name), CONSTANT);
    set(&mut frame, Some(name + FLAGS_PLACE), &FLAGS.to_be_bytes());
    set(&mut frame, Some(name + ENCODER_PLACE), ENCODER);
    let layout = StreamInfo::parse(&frame)?.layout?;
    Some(Description {
        offset: 0,
        frame,
        layout,
        name: Some(name),
    })
}

/// Offsets of frames in equal distances. When there are too many, every second one is dropped.
struct Places {
    offsets: Vec<u64>,
    /// Frames between two of them.
    step: u64,
}

impl Default for Places {
    fn default() -> Self {
        Self {
            offsets: Vec::new(),
            step: 1,
        }
    }
}

impl Places {
    const MAX: usize = 2048;

    fn add(&mut self, frame: u64, offset: u64) {
        if !frame.is_multiple_of(self.step) {
            return;
        }
        if self.offsets.len() == Self::MAX {
            let mut is_kept = false;
            self.offsets.retain(|_| {
                is_kept = !is_kept;
                is_kept
            });
            self.step *= 2;
        }
        self.offsets.push(offset);
    }

    /// Where each percent of the time begins, in parts of 256 of the file.
    fn table(&self, frames: u64, bytes: u64) -> [u8; TABLE_BYTES] {
        core::array::from_fn(|percent| {
            let frame = frames * percent as u64 / TABLE_BYTES as u64;
            let offset = usize::try_from(frame / self.step)
                .ok()
                .and_then(|index| self.offsets.get(index));
            let part = offset.map_or(0, |offset| offset * 256 / bytes.max(1));
            u8::try_from(part).unwrap_or(u8::MAX)
        })
    }
}

/// The CRC of 16 bits that LAME uses: that of the other formats with all bits in the opposite order.
#[derive(Default)]
struct LameChecksum {
    crc: Crc16,
    reversed: Vec<u8>,
}

impl LameChecksum {
    fn update(&mut self, data: &[u8]) {
        self.reversed.clear();
        self.reversed.extend(data.iter().map(|byte| byte.reverse_bits()));
        self.crc.update(&self.reversed);
    }

    fn to_bytes(&self) -> [u8; 2] {
        u16::from_be_bytes(self.crc.to_bytes()).reverse_bits().to_be_bytes()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn known_checksum() {
        let mut checksum = LameChecksum::default();
        checksum.update(b"123456789");
        assert_eq!(checksum.to_bytes(), 0xbb3d_u16.to_be_bytes());
    }

    #[test]
    fn the_table_follows_the_bytes() {
        const FRAMES: u64 = 10_000;
        let mut places = Places::default();
        (0..FRAMES).for_each(|frame| places.add(frame, frame * 100));
        let table = places.table(FRAMES, FRAMES * 100);
        for (percent, part) in table.into_iter().enumerate() {
            assert!(usize::from(part).abs_diff(percent * 256 / 100) <= 1);
        }
    }
}
