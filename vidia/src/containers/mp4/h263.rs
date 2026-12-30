//! The box that H.263 has in MP4 next to its name.

/// Content of `d263` for pictures of a size, 3GPP TS 26.244 section 6.8: who made it, version of the decoder, level, profile.
pub(in crate::containers) fn settings_of_h263((width, height): (u32, u32)) -> [u8; 7] {
    /// The lowest level of ITU-T H.263 annex X for pictures of a size, at the usual rates.
    const LEVELS: [(u32, u32, u8); 3] = [(176, 144, 10), (352, 288, 30), (720, 288, 60)];
    const HIGHEST_LEVEL: u8 = 70;
    const BASELINE: u8 = 0;
    let level = LEVELS
        .iter()
        .find(|&&(most_wide, most_high, _)| width <= most_wide && height <= most_high);
    let level = level.map_or(HIGHEST_LEVEL, |&(.., level)| level);
    [0, 0, 0, 0, 0, level, BASELINE]
}
