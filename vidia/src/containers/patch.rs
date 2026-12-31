//! Finding the one byte whose correction makes a description agree with itself again.

use std::{fmt, mem};

/// One byte that would be right in place of another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Patch {
    pub(super) offset: usize,
    pub(super) value: u8,
}

/// The best of the patches with its rank, the least being the best. `None` when two are equally good.
pub(super) fn only_best<R: Ord + fmt::Debug>(
    bytes: &mut [u8],
    patches: &[Patch],
    rank: impl Fn(&[u8], u32) -> R,
) -> Option<(R, Patch)> {
    let mut best: Option<(R, Patch)> = None;
    let mut is_only_one = true;
    for &patch in patches {
        let byte = bytes.get_mut(patch.offset)?;
        let old = mem::replace(byte, patch.value);
        let rank = rank(bytes, (old ^ patch.value).count_ones());
        *bytes.get_mut(patch.offset)? = old;
        match &best {
            Some((_, known)) if *known == patch => {}
            Some((least, _)) if rank == *least => is_only_one = false,
            Some((least, _)) if rank > *least => {}
            _ => {
                best = Some((rank, patch));
                is_only_one = true;
            }
        }
    }
    best.filter(|_| is_only_one)
}
