//! Finds out how far a damaged packet is good, although its checksum only tells that something in it is wrong.
//!
//! Behind a wrong bit the code is read from wrong places. The levels of the numbers then grow by half within a hundred samples, because a random bit says as often that a number lies above its level as below it, while the levels are made for 5 of 7 below. So the place is where the numbers began to grow without an end.

use alloc::{vec, vec::Vec};

use super::{Block, Description, PartKind, Parts, blocks, rewrite, separate};

/// Samples of each channel whose size is looked at together.
const STEP: usize = 64;

/// So many steps in front of the growth are given up, because the wrong bit was a while before anything could be seen of it.
const STEPS_IN_DOUBT: usize = 3;

/// Bytes of zeros in a row that no code has.
const IMPOSSIBLE_ZEROS: usize = 16;

fn mean<const N: usize>(frames: &[[i32; N]]) -> f64 {
    let sum: f64 = frames
        .as_flattened()
        .iter()
        .map(|number| f64::from(number.unsigned_abs()))
        .sum();
    sum / (frames.len() * N) as f64
}

/// Reads the numbers of a block up to the first one that is impossible, and tells how many of them come before they began to grow.
fn count_good<const N: usize>(
    description: &mut Description<'_, N>,
    frames: &mut [[i32; N]],
    most: u32,
    zeros: Option<usize>,
) -> usize {
    /// In every step the numbers get twice as large, more or less.
    const GROWTH: f64 = 1.3;
    let count = frames.len();
    let mut means = Vec::with_capacity(count.div_ceil(STEP));
    let mut is_whole = true;
    for chunk in frames.chunks_mut(STEP) {
        let read = description
            .numbers
            .read(&mut description.sound, description.exactness.as_mut(), chunk);
        let is_possible = chunk.as_flattened().iter().all(|number| number.unsigned_abs() <= most);
        let is_in_zeros = zeros.is_some_and(|zeros| description.sound.position() > zeros * 8);
        if read.is_err() || !is_possible || is_in_zeros {
            is_whole = false;
            break;
        }
        means.push(mean(chunk));
    }
    let mut good = means.len();
    while let Some(&[before, last]) = means.get(..good).and_then(<[f64]>::last_chunk)
        && last > before * GROWTH
    {
        good -= 1;
    }
    if is_whole && good == means.len() {
        return count;
    }
    good.saturating_sub(STEPS_IN_DOUBT) * STEP
}

/// The good samples of a block at its start, for each channel.
fn good_samples<const N: usize>(block: &Block, data: &[u8]) -> Option<usize> {
    /// The sum and the difference of two channels and what the predictors add have more bits than the samples.
    const MORE_BITS: u32 = 3;
    let mut description = Description::<N>::read(block, data).ok()?;
    let part = |wanted| {
        let mut parts = Parts::new(data).map_while(Result::ok);
        parts.find_map(|(kind, body)| (kind == wanted).then_some(body))
    };
    // Every program writes the levels, so without them their name is what was damaged.
    part(PartKind::Levels)?;
    let sound = part(PartKind::Sound)?;
    let zeros = sound
        .windows(IMPOSSIBLE_ZEROS)
        .position(|window| window.iter().all(|&byte| byte == 0));
    let bits = block.width().saturating_sub(block.shift()) + MORE_BITS;
    let most = u32::MAX >> u32::BITS.saturating_sub(bits);
    let mut frames = vec![[0; N]; block.samples as usize];
    let samples = count_good(&mut description, &mut frames, most, zeros);
    without_too_loud::<N>(block, data, samples)
}

/// The first samples as they are played, with their checksum.
fn play_part<const N: usize>(block: &Block, data: &[u8], samples: usize) -> Option<(Vec<[i32; N]>, u32)> {
    let mut description = Description::<N>::read(block, data).ok()?;
    let mut frames = vec![[0; N]; samples];
    let read = description
        .numbers
        .read(&mut description.sound, description.exactness.as_mut(), &mut frames);
    read.ok()?;
    description.prediction.undo(&mut frames);
    let checksum = separate(block, &mut frames);
    Some((frames, checksum))
}

/// Leaves out what is louder than the block can be, and what comes shortly before it.
fn without_too_loud<const N: usize>(block: &Block, data: &[u8], samples: usize) -> Option<usize> {
    if block.is_float() {
        return Some(samples);
    }
    let (frames, _) = play_part::<N>(block, data, samples)?;
    let bits = block.width().saturating_sub(block.shift()).max(1);
    let highest = i32::MAX >> i32::BITS.saturating_sub(bits);
    let is_too_loud = |frame: &[i32; N]| frame.iter().any(|sample| !(!highest..=highest).contains(sample));
    let place = frames.iter().position(is_too_loud);
    Some(place.map_or(samples, |place| (place / STEP).saturating_sub(STEPS_IN_DOUBT) * STEP))
}

/// The good part at the start of a damaged packet as a packet of its own, with its samples. `None` when there is none.
pub(crate) fn good_part(packet: &[u8]) -> Option<(Vec<u8>, u32)> {
    let mut samples = usize::MAX;
    for block in blocks(packet) {
        let (block, data, _) = block.ok()?;
        let good = if block.is_coded_as_one() {
            good_samples::<1>(&block, data)
        } else {
            good_samples::<2>(&block, data)
        };
        samples = samples.min(good?);
    }
    if samples == 0 || samples == usize::MAX {
        return None;
    }
    shortened(packet.to_vec(), samples)
}

/// The samples of a block that can be read before its bytes end.
fn readable_samples<const N: usize>(block: &Block, data: &[u8]) -> Option<usize> {
    let mut description = Description::<N>::read(block, data).ok()?;
    let mut frames = vec![[0; N]; block.samples as usize];
    let mut samples = 0;
    for chunk in frames.chunks_mut(STEP) {
        let read = description
            .numbers
            .read(&mut description.sound, description.exactness.as_mut(), chunk);
        if read.is_err() {
            break;
        }
        samples += chunk.len();
    }
    without_too_loud::<N>(block, data, samples)
}

/// What a file still has of its last packet, a single block, as a packet of its own with its samples. `None` when there is nothing.
pub(crate) fn part_of_cut(data: &[u8]) -> Option<(Vec<u8>, u32)> {
    let packet = rewrite::end_block(data)?;
    let block = Block::parse(&packet)?;
    let samples = if block.is_coded_as_one() {
        readable_samples::<1>(&block, &packet)
    } else {
        readable_samples::<2>(&block, &packet)
    }?;
    (samples > 0).then(|| shortened(packet, samples)).flatten()
}

/// Lets all blocks of a packet end after so many samples.
fn shortened(mut part: Vec<u8>, samples: usize) -> Option<(Vec<u8>, u32)> {
    let mut is_done = true;
    rewrite::for_blocks(&mut part, |block, data| {
        let checksum = if block.is_coded_as_one() {
            play_part::<1>(block, data, samples).map(|(_, checksum)| checksum)
        } else {
            play_part::<2>(block, data, samples).map(|(_, checksum)| checksum)
        };
        match checksum {
            Some(checksum) => rewrite::shorten(data, samples as u32, checksum),
            None => is_done = false,
        }
    });
    is_done.then_some((part, samples as u32))
}
