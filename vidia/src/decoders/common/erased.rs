//! Parts of compressed data that were overwritten with zeros.

/// Healthy streams of nearly empty pictures have runs of up to about 180 zeros.
const ERASED_BYTES: usize = 256;

/// Looks for zeros where a disk or a copy lost a sector and returns where they begin; zeros at the end are padding.
pub fn erased_part(data: &[u8]) -> Option<usize> {
    let end = data.iter().rposition(|&byte| byte != 0).unwrap_or(0);
    let mut run = 0;
    let last = data.iter().take(end).position(|&byte| {
        run = if byte == 0 { run + 1 } else { 0 };
        run >= ERASED_BYTES
    })?;
    Some(last + 1 - ERASED_BYTES)
}
