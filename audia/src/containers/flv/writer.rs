//! Writes tags of FLV and corrects the numbers about the whole file that its notes hold.

use alloc::vec::Vec;

use super::{
    MOST_NOTES_BYTES, Role, TIME_UNITS, TagPlace, is_start,
    notes::{DURATION, NUMBER_BYTES, number, value_of},
    tag::{FILE_SIGNATURE, HEADER_BYTES, SIZE_BYTES, Sound, TAG_HEADER_BYTES},
};
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::{error::Result, input::Input, output::Output};

const NOTES: u8 = 18;
const SOUND: u8 = 8;
/// Those that can be changed are far shorter.
const MOST_CONFIG_BYTES: usize = 1 << 12;
/// Of a number in the notes, in front of its 8 bytes.
const IS_LIST: u8 = 10;

/// The numbers in the notes of the new file.
#[derive(Default)]
struct Notes {
    /// Place and old value.
    duration: Option<(u64, f64)>,
    size: Option<u64>,
    /// Times in milliseconds of pictures to which players jump, with the places of the numbers that tell where these are in the file.
    jumps: Vec<(i32, u64)>,
}

pub(crate) struct FlvWriter<'w> {
    pub(crate) out: Output<'w>,
    sound: Sound,
    notes: Notes,
    /// Copied descriptions of the sound with their places.
    configs: Vec<(u64, Vec<u8>)>,
    /// Times and places of the pictures, as long as somebody needs them.
    pictures: Vec<(i32, u64)>,
    /// When the first and the last tag begin.
    ends: Option<(i32, i32)>,
}

impl<'w> FlvWriter<'w> {
    /// Copies the header of the old file or makes a new one.
    pub(crate) fn start(out: Output<'w>, input: &mut Input<'_>, start: u64, sound: Sound) -> Result<Self> {
        let header = input.up_to(start, HEADER_BYTES)?;
        if is_start(header) {
            Self::start_with(out, header, sound)
        } else {
            Self::start_with_sound(out, sound)
        }
    }

    /// The new file has nothing but sound.
    pub(crate) fn start_with_sound(out: Output<'w>, sound: Sound) -> Result<Self> {
        const HAS_SOUND: u8 = 4;
        let header = [FILE_SIGNATURE, &[HAS_SOUND], &(HEADER_BYTES as u32).to_be_bytes()].concat();
        Self::start_with(out, &header, sound)
    }

    fn start_with(mut out: Output<'w>, header: &[u8], sound: Sound) -> Result<Self> {
        out.write(header)?;
        out.write(&[0; SIZE_BYTES])?;
        Ok(Self {
            out,
            sound,
            configs: Vec::new(),
            notes: Notes::default(),
            pictures: Vec::new(),
            ends: None,
        })
    }

    fn write_size(&mut self, bytes: u32) -> Result<()> {
        self.out.write(&(TAG_HEADER_BYTES as u32 + bytes).to_be_bytes())
    }

    fn write_sound(&mut self, time: i32, parts: [&[u8]; 2]) -> Result<()> {
        let bytes = parts.iter().map(|part| part.len()).sum::<usize>() as u32;
        self.note_time(time);
        self.out.write(&header(SOUND, bytes, time))?;
        for part in parts {
            self.out.write(part)?;
        }
        self.write_size(bytes)
    }

    /// Writes a new packet.
    pub(crate) fn add_packet(&mut self, time: i32, packet: &[u8]) -> Result<()> {
        self.write_sound(time, [&self.sound.header(true), packet])
    }

    /// Writes the description of AAC.
    pub(crate) fn add_config(&mut self, config: &[u8]) -> Result<()> {
        self.write_sound(0, [&self.sound.header(false), config])
    }

    /// Puts another description in the place of the copied one. Both have the same length.
    pub(crate) fn replace_config(&mut self, old: &[u8], new: &[u8]) -> Result<()> {
        if old.is_empty() || old.len() != new.len() {
            return Ok(());
        }
        for (place, body) in &self.configs {
            if let Some(start) = body.windows(old.len()).position(|bytes| bytes == old) {
                self.out.overwrite(place + start as u64, new)?;
            }
        }
        Ok(())
    }

    /// Copies a tag, which gets another time.
    pub(crate) fn copy(&mut self, input: &mut Input<'_>, tag: TagPlace, time: i32) -> Result<()> {
        let place = self.out.position()?;
        if tag.role == Role::Picture && !self.notes.jumps.is_empty() {
            self.pictures.push((time, place));
        }
        let body = tag.offset + TAG_HEADER_BYTES as u64;
        let kind = if tag.role == Role::Packet {
            SOUND
        } else {
            input.up_to(tag.offset, 1)?.first().copied().unwrap_or(SOUND)
        };
        if matches!(tag.role, Role::Packet | Role::Picture) {
            self.note_time(time);
        }
        self.out.write(&header(kind, tag.bytes, time))?;
        let new_body = place + TAG_HEADER_BYTES as u64;
        if kind == NOTES && tag.bytes as usize <= MOST_NOTES_BYTES {
            let notes = input.exactly(body, tag.bytes as usize, "the notes of FLV")?;
            self.notes.find(notes, new_body);
        }
        if tag.role == Role::Config && self.sound.new_codec.is_some() && tag.bytes as usize <= MOST_CONFIG_BYTES {
            let config = input.exactly(body, tag.bytes as usize, "the description of the sound")?;
            self.configs.push((new_body, config.to_vec()));
        }
        self.out.copy(input, body..tag.end())?;
        self.write_size(tag.bytes)
    }

    /// `end` is that of the sound in seconds, when the old length does not hold any more.
    pub(crate) fn finish(&mut self, end: Option<f64>) -> Result<()> {
        let size = self.out.position()?;
        if let Some(place) = self.notes.size {
            self.out.overwrite(place, &(size as f64).to_be_bytes())?;
        }
        if let Some((place, told)) = self.notes.duration
            && let Some(end) = end.or_else(|| self.length_instead_of(told))
        {
            self.out.overwrite(place, &end.to_be_bytes())?;
        }
        self.pictures.sort_by_key(|&(time, _)| time);
        for (time, place) in core::mem::take(&mut self.notes.jumps) {
            let index = self.pictures.partition_point(|&(other, _)| other < time);
            if let Some(&(_, new)) = self.pictures.get(index) {
                self.out.overwrite(place, &(new as f64).to_be_bytes())?;
            }
        }
        self.out.flush()
    }

    /// Of the whole file in seconds, `None` when it is what the old file tells.
    fn length_instead_of(&self, told: f64) -> Option<f64> {
        const TOLERATED: f64 = 1.0;
        let seconds = |time: i32| f64::from(time) / f64::from(TIME_UNITS);
        let (first, last) = self.ends?;
        let length = seconds(last.saturating_sub(first));
        let is_right = (length - TOLERATED..=seconds(last) + TOLERATED).contains(&told);
        (!is_right).then_some(length)
    }

    fn note_time(&mut self, time: i32) {
        let (first, last) = self.ends.unwrap_or((time, time));
        self.ends = Some((first.min(time), last.max(time)));
    }

    /// The length that the old file told, in seconds.
    pub(crate) fn told_duration(&self) -> Option<f64> {
        self.notes.duration.map(|(_, duration)| duration)
    }
}

fn header(kind: u8, bytes: u32, time: i32) -> [u8; TAG_HEADER_BYTES] {
    let [_, s2, s1, s0] = bytes.to_be_bytes();
    let [t3, t2, t1, t0] = time.to_be_bytes();
    [kind, s2, s1, s0, t2, t1, t0, t3, 0, 0, 0]
}

/// The numbers of a list with their places in the notes.
fn list<'a>(notes: &'a [u8], name: &str) -> Option<impl Iterator<Item = (usize, f64)> + use<'a>> {
    let (place, value) = value_of(notes, name)?;
    let [IS_LIST, rest @ ..] = value else {
        return None;
    };
    let (count, values) = rest.split_first_chunk()?;
    let first = place + 1 + count.len() + 1;
    let values = values.as_chunks::<{ 1 + NUMBER_BYTES }>().0.iter().enumerate();
    let values = values.take(u32::from_be_bytes(*count) as usize);
    Some(values.map_while(move |(index, value)| Some((first + index * (1 + NUMBER_BYTES), number(value)?))))
}

impl Notes {
    /// `start` is the place of the notes in the new file.
    fn find(&mut self, notes: &[u8], start: u64) {
        let single = |name| {
            let (place, value) = value_of(notes, name)?;
            Some((start + place as u64 + 1, number(value)?))
        };
        self.duration = self.duration.or_else(|| single(DURATION));
        self.size = self.size.or_else(|| single("filesize").map(|(place, _)| place));
        if self.jumps.is_empty()
            && let (Some(places), Some(times)) = (list(notes, "filepositions"), list(notes, "times"))
        {
            let jumps = places.zip(times);
            self.jumps = jumps
                .map(|((place, _), (_, seconds))| ((seconds * 1000.0).round() as i32, start + place as u64))
                .collect();
        }
    }
}
