//! Writes a WAV file whose header is lost. What is left of the chunks is used first, then a reference, and what neither tells has to come from the samples.

mod channels;
mod pcm;

use std::ops::Range;

use self::pcm::Known;
use super::{Change, ChangeKind, Changes, DamagedSound, Reference, RepairOptions};
use crate::{
    containers::wav::remains::{self, Description, Fields, SHORTEST_HEADER_BYTES},
    error::{Error, Result},
    input::Input,
    media::{PcmEncoding, PcmLayout},
    output::Output,
    samples::samples_to_time,
};

const CHUNK_HEADER_BYTES: u64 = 8;
const FORM: [u8; 4] = *b"WAVE";
/// How far behind the start the header may be overwritten with something else than sound.
const LONGEST_NOISE: u64 = 1 << 17;
const BLOCK_BYTES: u64 = 512;

pub(super) fn write(
    mut input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let input = &mut input;
    let description = remains::find_description(input, start)?;
    if let Some(Description {
        place,
        sound: Some(sound),
        ..
    }) = &description
    {
        let chunks = place.start..sound.start - CHUNK_HEADER_BYTES;
        let chunks = input.take(
            chunks.start,
            (chunks.end - chunks.start) as usize,
            "the chunks in front of the sound",
        )?;
        changes.push(Change::new(ChangeKind::DescriptionRewritten, Some(start)));
        let file = NewFile {
            chunks,
            silence: (0, 0),
            sound: sound.clone(),
            behind: behind(sound, input.size()),
        };
        return file.write(input, out);
    }
    let found = Sound::find(input, start, description.as_ref(), options.reference.as_ref())?;
    let body = match (&description, options.reference.as_ref().and_then(Reference::of_wav)) {
        (Some(description), _) => {
            let body = description.body();
            input.take(body.start, (body.end - body.start) as usize, "the format chunk")?
        }
        (None, Some(reference)) => reference.body.clone(),
        (None, None) => remains::describe(found.layout, found.channels, found.sample_rate),
    };
    let kind = if found.is_guessed {
        ChangeKind::DescriptionGuessed
    } else {
        ChangeKind::DescriptionRewritten
    };
    changes.push(Change::new(kind, Some(start)));
    let mut sound = found.sound;
    let mut silence = (0, 0);
    let noise = found.noise_bytes;
    if noise > 0 && options.damaged_sound != DamagedSound::Keep {
        let is_dropped = options.trim_start || options.damaged_sound == DamagedSound::Remove;
        let frame = u64::from(found.layout.bytes) * u64::from(found.channels);
        changes.push(Change {
            time: Some(std::time::Duration::ZERO),
            duration: Some(samples_to_time(noise / frame, found.sample_rate)),
            ..Change::new(
                if is_dropped {
                    ChangeKind::Removed
                } else {
                    ChangeKind::Silenced
                },
                Some(sound.start),
            )
        });
        sound.start += noise;
        if !is_dropped {
            silence = (noise, silent_byte(found.layout));
        }
    }
    let mut chunks = Vec::new();
    chunks.extend(*b"fmt ");
    chunks.extend((body.len() as u32).to_le_bytes());
    chunks.extend(body);
    let file = NewFile {
        chunks,
        silence,
        sound,
        behind: found.behind,
    };
    file.write(input, out)
}

/// The end of a chunk with this body.
fn behind(sound: &Range<u64>, size: u64) -> u64 {
    let len = sound.end - sound.start;
    (sound.start + len.next_multiple_of(2)).min(size)
}

const fn silent_byte(layout: PcmLayout) -> u8 {
    match layout.encoding {
        PcmEncoding::Unsigned => 0x80,
        PcmEncoding::ALaw => 0xd5,
        PcmEncoding::MuLaw => 0xff,
        PcmEncoding::Signed | PcmEncoding::Float => 0,
    }
}

/// What the samples and the remains of the header tell.
struct Sound {
    layout: PcmLayout,
    channels: u16,
    sample_rate: u32,
    is_guessed: bool,
    sound: Range<u64>,
    /// Bytes at the start of the sound that are none.
    noise_bytes: u64,
    /// Where the chunks behind the sound begin.
    behind: u64,
}

impl Sound {
    fn find(
        input: &mut Input<'_>,
        start: u64,
        description: Option<&Description>,
        reference: Option<&Reference>,
    ) -> Result<Self> {
        let chunk = remains::find_sound(input, start)?;
        let place = match &chunk {
            Some(sound) => sound.clone(),
            None => start..remains::find_tail(input, start)?.unwrap_or_else(|| input.size()),
        };
        let told = match (description, reference.and_then(Reference::of_wav)) {
            (Some(description), _) => {
                let layout = description
                    .layout
                    .ok_or_else(|| Error::damaged("nothing tells where the packets of the sound are", place.start))?;
                Some((layout, description.channels, description.sample_rate))
            }
            (None, Some(reference)) => Some((reference.layout, reference.channels, reference.sample_rate)),
            (None, None) => None,
        };
        let fields = if told.is_none() {
            remains::read_fields(input, start)?
        } else {
            Fields::default()
        };
        let known = Known {
            layout: told.map(|(layout, ..)| layout),
            sample_bytes: fields.frame.map(|(bytes, _)| bytes),
            channels: told
                .map(|(_, channels, _)| channels)
                .or(fields.frame.map(|(_, channels)| channels)),
            start: chunk.as_ref().map(|chunk| chunk.start),
        };
        let found = pcm::find(input, place.clone(), &known)?;
        let (Some(found), known_rate) = (found, told.map(|(.., rate)| rate).or(fields.sample_rate)) else {
            let what = "the header is lost, and the samples do not tell how they are stored";
            return Err(Error::damaged(what, start));
        };
        let layout = told.map_or_else(|| found.pcm.form.layout(), |(layout, ..)| layout);
        let mut sound = Self {
            layout,
            channels: found.pcm.channels,
            sample_rate: known_rate.unwrap_or_else(|| found.pcm.form.usual_rate()),
            is_guessed: told.is_none() && (known_rate.is_none() || fields.frame.is_none()),
            behind: if chunk.is_some() {
                behind(&place, input.size())
            } else {
                place.end
            },
            sound: place.clone(),
            noise_bytes: 0,
        };
        if chunk.is_none() {
            let least = description.map(|description| description.place.end + CHUNK_HEADER_BYTES);
            sound.set_start(input, place, found, least)?;
        }
        Ok(sound)
    }

    /// Finds the first sample of a file that does not tell where it is.
    fn set_start(
        &mut self,
        input: &mut Input<'_>,
        place: Range<u64>,
        found: pcm::Found,
        least: Option<u64>,
    ) -> Result<()> {
        let (width, frame) = (u64::from(found.pcm.form.bytes()), u64::from(found.pcm.frame_bytes()));
        // The last sample is one of the last channel, but a byte may follow for an even length.
        let end = (0..2)
            .filter_map(|padding| place.end.checked_sub(padding))
            .find(|end| end % width == found.phase);
        let phase = end.unwrap_or(found.phase) % frame;
        let align = |from: u64| from + (phase + frame - from % frame) % frame;
        let first_sound = first_sound(input, &place, found)?;
        // Overwritten bytes at the start were the header, otherwise it was cut off.
        let from = match (least, first_sound > place.start) {
            (Some(least), _) => least,
            (None, true) => place.start + SHORTEST_HEADER_BYTES,
            (None, false) => place.start,
        };
        let first = align(from).min(place.end);
        self.sound = first..first + (place.end - first) / frame * frame;
        self.noise_bytes = (align(first_sound).max(first) - first).min(self.sound.end - self.sound.start);
        Ok(())
    }
}

/// Where the first bytes are that look like sound of this form. Zeros at the start do not.
fn first_sound(input: &mut Input<'_>, place: &Range<u64>, found: pcm::Found) -> Result<u64> {
    let mut from = place.start;
    let limit = place.end.min(place.start + LONGEST_NOISE);
    if input
        .up_to(from, SHORTEST_HEADER_BYTES as usize)?
        .iter()
        .all(|&byte| byte == 0)
    {
        return Ok(from + 1);
    }
    while from < limit {
        let block = input.up_to(from, BLOCK_BYTES.min(place.end - from) as usize)?;
        if pcm::is_like(block, from, found) {
            return Ok(from);
        }
        from += BLOCK_BYTES;
    }
    // Nothing tells the noise from the sound.
    Ok(place.start)
}

struct NewFile {
    /// All of them in front of that with the sound.
    chunks: Vec<u8>,
    /// The number of silent bytes and their value.
    silence: (u64, u8),
    sound: Range<u64>,
    /// Where the chunks behind the sound begin.
    behind: u64,
}

impl NewFile {
    fn write(&self, input: &mut Input<'_>, mut out: Output<'_>) -> Result<()> {
        let (silent_bytes, silent_byte) = self.silence;
        let sound = silent_bytes + (self.sound.end - self.sound.start);
        let padding = sound % 2;
        let chunks_bytes = self.chunks.len() as u64;
        let front = FORM.len() as u64 + chunks_bytes + CHUNK_HEADER_BYTES;
        let mut behind = self.behind..input.size();
        let mut all = front + sound + padding + (behind.end - behind.start);
        if all > u64::from(u32::MAX) {
            // The largest size stands for one that is not known, and the sound goes on to the end of the file.
            behind.start = behind.end;
            all = front + sound;
        }
        let is_long = all > u64::from(u32::MAX);
        let size_of = |bytes: u64| if is_long { u32::MAX } else { bytes as u32 }.to_le_bytes();
        let head = [
            &b"RIFF"[..],
            &size_of(all),
            &FORM,
            &self.chunks,
            b"data",
            &size_of(sound),
        ]
        .concat();
        out.write(&head)?;
        let silence = vec![silent_byte; silent_bytes as usize];
        out.write(&silence)?;
        out.copy(input, self.sound.clone())?;
        if !is_long && padding > 0 {
            out.write(&[0])?;
        }
        out.copy(input, behind)?;
        out.flush()
    }
}
