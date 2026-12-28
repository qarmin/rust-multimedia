use super::{Patches, in_checksum, wrong_byte};
use crate::{containers::matroska::checksums, error::Result, input::Input};

/// In longer elements a wrong bit would explain too many other kinds of damage by chance.
const MOST_BYTES: u64 = 1 << 20;

pub(super) fn find(input: &mut Input<'_>, start: u64) -> Result<Patches> {
    let mut patches = Patches::new();
    for (place, covers) in checksums::places(input, start)? {
        let size = input.size();
        input.control().report(place, size);
        let bytes = covers.end - covers.start;
        if bytes > MOST_BYTES {
            continue;
        }
        let right = u32::from_le_bytes(checksums::compute(input, covers.clone())?);
        let told = input.exactly(place, size_of::<u32>(), "a checksum")?;
        let difference = u32::from_le_bytes(told.first_chunk().copied().unwrap_or_default()) ^ right;
        if difference == 0 {
            continue;
        }
        let (place, wrong) = if let Some(patch) = in_checksum(difference) {
            (place + patch.0 as u64, patch.1)
        } else if let Some((distance, wrong)) = wrong_byte(difference.reverse_bits(), bytes as usize) {
            (covers.end - 1 - distance as u64, wrong.reverse_bits())
        } else {
            continue;
        };
        let byte = input.up_to(place, 1)?.first().copied().unwrap_or_default();
        patches.insert(place, byte ^ wrong);
    }
    Ok(patches)
}
