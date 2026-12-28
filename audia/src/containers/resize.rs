//! New files from those whose sound is one piece, with sizes that fit.

use alloc::{format, vec, vec::Vec};
use core::ops::Range;

use super::blocks::{BlockFile, Counts, SizeField};
#[cfg(feature = "wav")]
use crate::bytes::ByteReader;
use crate::{
    error::Result,
    input::Input,
    media::{DsdLayout, Endian},
    output::Output,
};

/// Copies a file from its first header at `start` up to its last whole block of sound and writes the sizes that fit it.
///
/// Only for files in which nothing follows the sound, which are those that were cut or never finished.
pub(crate) fn copy_with_sizes(input: &mut Input<'_>, start: u64, file: &BlockFile, out: &mut Output<'_>) -> Result<()> {
    let sound = file.start..file.start + file.block_bytes();
    let end = sound.end;
    write(input, start, file, (sound, end..end), out)
}

/// Copies a file with other sound, which `write_sound` makes of the old one, and writes the sizes that fit it. `write_sound` returns the number of samples for the headers, which otherwise stays, because only the frames tell it.
#[cfg(feature = "wav")]
pub(crate) fn copy_with_new_sound(
    input: &mut Input<'_>,
    start: u64,
    mut file: BlockFile,
    out: &mut Output<'_>,
    write_sound: impl FnOnce(Input<'_>, Output<'_>) -> Result<Option<u64>>,
) -> Result<()> {
    let new_start = out.position()?;
    out.copy(input, start..file.start)?;
    let sound_start = out.position()?;
    let mut sound = super::wav::sound_of(input.lend(), file.start..file.start + file.bytes).into_input();
    sound.missing_bytes = file.missing_bytes;
    let samples = write_sound(sound, out.lend())?;
    let old_end = start + (file.start + file.bytes - start).next_multiple_of(file.alignment);
    file.bytes = out.position()? - sound_start;
    let rest = old_end.min(input.size())..input.size();
    finish(input, (start, new_start), &file, (file.bytes, rest), samples, out)
}

/// Copies the headers, the `sound` and what follows it. The numbers in the headers are those of `file`, which has nothing but this sound.
fn write(
    input: &mut Input<'_>,
    start: u64,
    file: &BlockFile,
    (sound, rest): (Range<u64>, Range<u64>),
    out: &mut Output<'_>,
) -> Result<()> {
    let new_start = out.position()?;
    out.copy(input, start..file.start)?;
    let sound_bytes = sound.end - sound.start;
    out.copy(input, sound)?;
    finish(
        input,
        (start, new_start),
        file,
        (sound_bytes, rest),
        file.samples(),
        out,
    )
}

/// Copies what follows the sound and corrects the sizes.
fn finish(
    input: &mut Input<'_>,
    (start, new_start): (u64, u64),
    file: &BlockFile,
    (sound_bytes, rest): (u64, Range<u64>),
    samples: Option<u64>,
    out: &mut Output<'_>,
) -> Result<()> {
    // Places in the new file as if it began where the old one does.
    let sound_end = file.start + sound_bytes;
    let new_rest = start + (sound_end - start).next_multiple_of(file.alignment);
    out.write(&vec![0; (new_rest - sound_end) as usize])?;
    out.copy(input, rest.clone())?;
    let file_end = new_rest + (rest.end - rest.start);
    for &SizeField { offset, bytes, counts } in &file.sizes {
        let behind = |old| {
            if rest.contains(&old) {
                old - rest.start + new_rest - start
            } else {
                0
            }
        };
        let Some(size) = number_of(counts, file, (sound_end, file_end), samples, behind) else {
            continue;
        };
        let place = if offset < file.start {
            offset
        } else {
            offset - rest.start + new_rest
        };
        out.overwrite(new_start + place - start, &to_bytes(size, bytes, file.endian))?;
    }
    Ok(())
}

/// What a field of the headers has to tell, `None` when that is not known. `file` has the length of the new sound.
fn number_of(
    counts: Counts,
    file: &BlockFile,
    (sound_end, file_end): (u64, u64),
    samples: Option<u64>,
    behind: impl Fn(u64) -> u64,
) -> Option<u64> {
    Some(match counts {
        Counts::FileFrom(from) => file_end - from,
        Counts::SoundFrom(from) => sound_end - from,
        Counts::Elsewhere => u64::MAX,
        Counts::Sound => sound_end - file.start,
        Counts::Blocks => file.blocks(),
        Counts::Behind(old) => behind(old),
        Counts::Samples => samples?,
        Counts::Bits => samples? * u64::from(DsdLayout::BITS_PER_SAMPLE),
    })
}

/// Where the file ends by its first header.
#[cfg(feature = "wav")]
pub(super) fn told_end(input: &mut Input<'_>, file: &BlockFile) -> Result<Option<u64>> {
    const WHAT: &str = "the size of the file";
    const SHORT_BYTES: u8 = 4;
    let told = file.sizes.iter().find_map(|field| match field.counts {
        Counts::FileFrom(from) => Some((from, field)),
        _ => None,
    });
    let Some((from, field)) = told else {
        return Ok(None);
    };
    let bytes = input.exactly(field.offset, usize::from(field.bytes), WHAT)?;
    let mut reader = ByteReader::new(bytes, field.offset, file.endian, WHAT);
    let told = if field.bytes == SHORT_BYTES {
        u64::from(reader.u32()?)
    } else {
        reader.u64()?
    };
    Ok(Some(from.saturating_add(told)))
}

/// What the fields in front of the sound have to tell when the whole file has `size` bytes, with their places.
#[cfg(feature = "wav")]
pub(super) fn sizes_for(file: &BlockFile, size: u64) -> Vec<(u64, Vec<u8>)> {
    let ends = (file.start + file.bytes, size);
    let fields = file.sizes.iter().filter(|field| field.offset < file.start);
    fields
        .filter_map(|field| {
            let number = number_of(field.counts, file, ends, None, |old| old)?;
            Some((field.offset, to_bytes(number, field.bytes, file.endian)))
        })
        .collect()
}

/// Copies the blocks that contain the samples that `choose` tells for a sample rate.
#[cfg(feature = "cut")]
pub(super) fn copy_part(
    input: &mut Input<'_>,
    start: u64,
    mut file: BlockFile,
    out: &mut Output<'_>,
    choose: impl FnOnce(u32) -> Range<u64>,
) -> Result<crate::cut::Cut> {
    use crate::{
        codecs,
        error::{Error, ErrorKind},
        media::{Track, TrackLabel},
    };

    let sample_rate = file.format.sample_rate;
    let wanted = choose(sample_rate);
    let unknown = || Error::unsupported(format!("cutting {} in a file of blocks", file.format.codec));
    let all = file.samples().ok_or_else(unknown)?;
    let block_bytes = u64::from(file.format.block_bytes);
    let channels = file.format.channels.count();
    let block_samples = file.format.codec.samples_in(block_bytes, block_bytes, channels);
    let block_samples = block_samples.filter(|&samples| samples > 0).ok_or_else(unknown)?;
    let wanted = wanted.start..wanted.end.min(all);
    if wanted.start >= wanted.end {
        return Err(Error::new(
            ErrorKind::InvalidRequest,
            "the part starts behind the end of the sound",
        ));
    }
    let preroll = codecs::open(
        &Track {
            id: 0,
            codec: file.format.codec,
            sample_rate,
            channels: file.format.channels,
            sample_format: crate::samples::SampleFormat::I16,
            time_base: crate::media::TimeBase::of_samples(sample_rate),
            samples: None,
            label: TrackLabel::NONE,
            coded_bytes: None,
            codec_config: file.format.codec_config.clone(),
        },
        input.control(),
    )?
    .preroll();

    let first = wanted.start / block_samples;
    let last = wanted.end.div_ceil(block_samples);
    let place = |block: u64| file.start + (block * block_bytes).min(file.block_bytes());
    let sound = place(first)..place(last);
    let old_end = start + (file.start + file.bytes - start).next_multiple_of(file.alignment);
    let rest = old_end.min(input.size())..input.size();
    let played_from = first * block_samples;
    let counts_samples = file
        .sizes
        .iter()
        .any(|size| matches!(size.counts, Counts::Samples | Counts::Bits));
    let block_end = (last * block_samples).min(all);
    let played_to = if counts_samples { wanted.end } else { block_end };
    file.bytes = sound.end - sound.start;
    file.told_samples = counts_samples.then_some(played_to - played_from);
    write(input, start, &file, (sound, rest), out)?;
    Ok(crate::cut::Cut {
        sample_rate,
        wanted_start: wanted.start,
        wanted_end: wanted.end,
        start: played_from,
        end: played_to,
        unsettled: match first {
            0 => 0,
            _ if crate::cut::never_settles(file.format.codec) => played_to - played_from,
            _ => u64::from(preroll).min(played_to - played_from),
        },
        packets: file.blocks(),
    })
}

fn to_bytes(size: u64, bytes: u8, endian: Endian) -> Vec<u8> {
    let unused = size_of::<u64>() - usize::from(bytes);
    if u32::try_from(size).is_err() && unused > 0 {
        // Read as unknown in WAV; other formats of 32 bits cannot be that long.
        return vec![u8::MAX; usize::from(bytes)];
    }
    let mut out: Vec<_> = size.to_be_bytes().into_iter().skip(unused).collect();
    if endian == Endian::Little {
        out.reverse();
    }
    out
}
