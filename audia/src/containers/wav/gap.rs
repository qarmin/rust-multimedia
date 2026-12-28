//! Where bytes are missing inside of the sound of WAV with ADPCM. Every block begins with fields that hold only some values, so it shows from where on blocks no longer begin where they should. When whole blocks are missing, the size of the step does not go on there.

use core::ops::Range;

use super::reader;
use crate::{
    codecs::adpcm::steps::Steps,
    containers::{blocks::BlockFile, resize::told_end},
    error::Result,
    input::Input,
    media::{AdpcmKind, Codec},
    problem::Problems,
};

/// Blocks behind the gap that have to begin in the right place.
const SURE_BLOCKS: u64 = 3;

/// Whole blocks of the file that are damaged or missing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Gap {
    /// Place in the file where the first of them begins, and that of the next good one.
    pub(crate) start: u64,
    pub(crate) end: u64,
    /// Bytes that belong between these places.
    pub(crate) bytes: u64,
    /// In samples of one channel from the start of the sound.
    pub(crate) time: u64,
    pub(crate) samples: u64,
    pub(crate) sample_rate: u32,
}

/// Whether the start of a block has numbers that the codec allows.
fn begins_block(kind: AdpcmKind, channels: usize, data: &[u8]) -> bool {
    const LAST_STEP: u8 = 88;
    const COEFFICIENTS: u8 = 7;
    const LEAST_DELTA: i16 = 16;
    if kind == AdpcmKind::Ima {
        let (starts, _) = data.as_chunks::<4>();
        return starts.len() >= channels
            && starts
                .iter()
                .take(channels)
                .all(|&[_, _, step, unused]| step <= LAST_STEP && unused == 0);
    }
    let Some((coefficients, rest)) = data.split_at_checked(channels) else {
        return false;
    };
    let (deltas, _) = rest.as_chunks::<2>();
    deltas.len() >= channels
        && coefficients.iter().all(|&index| index < COEFFICIENTS)
        && deltas
            .iter()
            .take(channels)
            .all(|&delta| i16::from_le_bytes(delta) >= LEAST_DELTA)
}

/// Bytes that the file has less than its first header tells. When chunks follow the sound, they lie where its last bytes should be, and the size of the sound alone tells too few.
fn missing_in_file(input: &mut Input<'_>, file: &BlockFile) -> Result<u64> {
    let told = told_end(input, file)?;
    Ok(told.map_or(0, |told| told.saturating_sub(input.size())))
}

/// `None` for other codecs, when nothing or only the end is missing, and when the blocks do not tell the place.
pub(crate) fn find_gap(input: &mut Input<'_>, start: u64) -> Result<Option<Gap>> {
    let file = reader::read(input, start, &mut Problems::default())?;
    let Codec::Adpcm(kind @ (AdpcmKind::Ima | AdpcmKind::Microsoft)) = file.format.codec else {
        return Ok(None);
    };
    let block_bytes = u64::from(file.format.block_bytes);
    let told = file.bytes.saturating_add(file.missing_bytes);
    let missing = match missing_in_file(input, &file)? {
        // A size that makes no sense tells nothing.
        missing if missing >= told => file.missing_bytes,
        // The sound cannot reach beyond the end of the whole file.
        missing if missing < file.missing_bytes => return Ok(None),
        missing => missing,
    };
    // Behind whole blocks that are missing all others begin where they should.
    let blocks = if missing.is_multiple_of(block_bytes) {
        find_seam(input, &file, kind, missing)?
    } else {
        find_shifted(input, &file, kind, missing)?
    };
    let Some(Range {
        start: before,
        end: behind,
    }) = blocks
    else {
        return Ok(None);
    };
    // The last block in front of the gap has a good start, but not all that follows it.
    let blocks = behind - before + 1;
    let bytes = blocks * block_bytes;
    if bytes < missing {
        return Ok(None);
    }
    let block_samples = kind.samples_in(block_bytes, file.format.channels.count());
    Ok(Some(Gap {
        start: file.start + (before - 1) * block_bytes,
        end: file.start + behind * block_bytes - missing,
        bytes,
        time: (before - 1).saturating_mul(block_samples),
        samples: blocks.saturating_mul(block_samples),
        sample_rate: file.format.sample_rate,
    }))
}

/// The number of blocks with a good start in front of the gap, never 0, and that of the first good one behind it.
fn find_shifted(input: &mut Input<'_>, file: &BlockFile, kind: AdpcmKind, missing: u64) -> Result<Option<Range<u64>>> {
    const HEADER_BYTES: usize = 4;
    let block_bytes = u64::from(file.format.block_bytes);
    let told = file.bytes.saturating_add(file.missing_bytes);
    let channels = usize::from(file.format.channels.count());
    let mut begins_at = |place: u64| -> Result<bool> {
        let data = input.up_to(file.start + place, HEADER_BYTES * channels)?;
        Ok(begins_block(kind, channels, data))
    };
    let all = told / block_bytes;
    let mut behind = all;
    while let Some(place) = behind
        .checked_sub(1)
        .and_then(|block| (block * block_bytes).checked_sub(missing))
        && begins_at(place)?
    {
        behind -= 1;
    }
    let mut before = 0;
    while (before + 1) * block_bytes <= told - missing && begins_at(before * block_bytes)? {
        before += 1;
    }
    if before == 0 || before > behind || all - behind < SURE_BLOCKS || behind - before > missing / block_bytes + 2 {
        return Ok(None);
    }
    Ok(Some(before..behind))
}

/// The same for whole blocks that are missing: the only place where the size of the step does not go on.
fn find_seam(input: &mut Input<'_>, file: &BlockFile, kind: AdpcmKind, missing: u64) -> Result<Option<Range<u64>>> {
    if missing == 0 {
        return Ok(None);
    }
    let block_bytes = u64::from(file.format.block_bytes);
    let channels = usize::from(file.format.channels.count());
    let count = file.bytes.saturating_add(file.missing_bytes).saturating_sub(missing) / block_bytes;
    let mut seam = None;
    let mut before: Option<Steps> = None;
    for block in 0..count {
        let data = input.up_to(file.start + block * block_bytes, block_bytes as usize)?;
        let Some(steps) = Steps::of_block(kind, channels, data) else {
            return Ok(None);
        };
        if before.is_some_and(|before| before.last != steps.first) && seam.replace(block).is_some() {
            return Ok(None);
        }
        before = Some(steps);
    }
    let seam = seam.filter(|&seam| seam >= SURE_BLOCKS && count - seam >= SURE_BLOCKS);
    Ok(seam.map(|seam| seam..seam + missing / block_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn starts_of_blocks_are_told_from_other_bytes() {
        let ima = |data: &[u8]| begins_block(AdpcmKind::Ima, 2, data);
        assert!(ima(&[1, 2, 88, 0, 3, 4, 0, 0, 0xff]));
        assert!(!ima(&[1, 2, 89, 0, 3, 4, 0, 0]));
        assert!(!ima(&[1, 2, 88, 0, 3, 4, 0, 1]));
        assert!(!ima(&[1, 2, 88, 0]));
        let microsoft = |data: &[u8]| begins_block(AdpcmKind::Microsoft, 2, data);
        assert!(microsoft(&[0, 6, 16, 0, 0, 1]));
        assert!(!microsoft(&[0, 7, 16, 0, 0, 1]));
        assert!(!microsoft(&[0, 6, 15, 0, 0, 1]));
        assert!(!microsoft(&[0, 6, 16, 0, 0]));
    }
}
