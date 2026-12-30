//! Headers of AC-3 and E-AC-3 (ETSI TS 102 366).

pub(crate) const SYNC: [u8; 2] = [0x0B, 0x77];
/// Up to the byte with the version.
const HEADER: usize = 6;

/// Newer versions are E-AC-3.
pub(crate) const NEWEST_AC3: u8 = 10;

/// In bytes, at least the header.
pub(crate) fn frame_size(data: &[u8]) -> Option<usize> {
    const NEWEST: u8 = 16;
    /// In kbit/s, for two codes each.
    const RATES: [usize; 19] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 576, 640,
    ];
    let header = data.first_chunk::<HEADER>()?;
    if !header.starts_with(&SYNC) {
        return None;
    }
    let version = header[5] >> 3;
    let words = if version <= NEWEST_AC3 {
        let code = usize::from(header[4] & 0x3F);
        let rate = *RATES.get(code / 2)?;
        match header[4] >> 6 {
            0 => rate * 2,
            1 => rate * 320 / 147 + code % 2,
            2 => rate * 3,
            _ => return None,
        }
    } else if version <= NEWEST {
        usize::from(u16::from_be_bytes([header[2], header[3]]) & 0x7FF) + 1
    } else {
        return None;
    };
    Some(words * 2).filter(|&size| size >= HEADER)
}

/// What MP4 repeats from the header of a frame.
#[cfg(any(feature = "convert", all(feature = "repair", feature = "sound", feature = "mp4")))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Content {
    /// `dac3`
    Plain([u8; 3]),
    /// `dec3`
    Enhanced([u8; 5]),
}

#[cfg(any(feature = "convert", all(feature = "repair", feature = "sound", feature = "mp4")))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Description {
    pub(crate) content: Content,
    pub(crate) channels: u16,
}

/// Of a stream with frames like this one.
#[cfg(any(feature = "convert", all(feature = "repair", feature = "sound", feature = "mp4")))]
pub(crate) fn describe(frame: &[u8]) -> Option<Description> {
    /// Channels in front and behind, by `acmod`.
    const CHANNELS: [u16; 8] = [2, 1, 2, 3, 3, 4, 4, 5];
    const KILOBIT: usize = 1000;
    let &[_, _, _, _, codes, version, mode, more, ..] = frame else {
        return None;
    };
    let id = u32::from(version >> 3);
    if version >> 3 > NEWEST_AC3 {
        let header = super::headers::ac3_frame(frame)?;
        let (acmod, lfe) = (codes >> 1 & 7, u16::from(codes & 1));
        let bits = frame.len() * 8 * header.rate as usize / header.samples as usize;
        let rate = (bits / KILOBIT) as u64 & 0x1FFF;
        // one independent stream without others that depend on it
        let content = u64::from(codes >> 6) << 22 | u64::from(id) << 17 | u64::from(acmod) << 9 | u64::from(lfe) << 8;
        let [_, _, _, bytes @ ..] = (rate << 27 | content).to_be_bytes();
        return Some(Description {
            content: Content::Enhanced(bytes),
            channels: CHANNELS.get(usize::from(acmod))? + lfe,
        });
    }
    let acmod = mode >> 5;
    // levels of the mix that only some modes have stand in front of the flag
    let levels = [acmod & 1 == 1 && acmod != 1, acmod & 4 != 0, acmod == 2];
    let skipped = 3 + 2 * levels.iter().filter(|&&has_level| has_level).count();
    let lfe = u16::from_be_bytes([mode, more]) << skipped >> 15;
    let bits = u32::from(codes >> 6) << 22
        | id << 17
        | u32::from(version & 7) << 14
        | u32::from(acmod) << 11
        | u32::from(lfe) << 10
        | u32::from(codes >> 1 & 0x1F) << 5;
    let [_, bytes @ ..] = bits.to_be_bytes();
    Some(Description {
        content: Content::Plain(bytes),
        channels: CHANNELS.get(usize::from(acmod))? + lfe,
    })
}
