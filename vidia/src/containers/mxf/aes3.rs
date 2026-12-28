//! Sound of D-10: words of AES3 for eight channels, one after the other (SMPTE ST 386 section 5.3 and ST 331 section 7.1).

const CHANNELS: usize = 8;
const WORD: usize = size_of::<u32>();
/// Bytes of a sample as AES3 has it.
const WIDEST: usize = 3;
/// Flags, the number of samples in each channel, and which channels are valid.
const HEADER: usize = 4;

/// Whether the elements with this number are such sound.
pub(super) const fn is_aes3(number: u32) -> bool {
    /// A sound item that is compatible with SDTI-CP.
    const ITEM: u8 = 0x06;
    const ELEMENT: u8 = 0x10;
    matches!(number.to_be_bytes(), [ITEM, _, ELEMENT, _])
}

/// Whether samples that take so many bytes in all channels can be taken out of the words.
pub(super) const fn is_possible(block: u32, channels: u32) -> bool {
    channels > 0 && channels as usize <= CHANNELS && matches!(block / channels, 2 | 3)
}

/// The samples of the first channels with the lowest byte first, as many as the element has.
pub(super) fn samples(element: &[u8], block: usize, channels: usize) -> Vec<u8> {
    /// Below the lowest bit of a sample are the number of the channel and the mark of the first word of a block.
    const SAMPLE_AT: u32 = 4;
    let Some((&[_, low, high, _], words)) = element.split_first_chunk::<HEADER>() else {
        return Vec::new();
    };
    let Some(width) = block.checked_div(channels).filter(|&width| width <= WIDEST) else {
        return Vec::new();
    };
    let count = usize::from(u16::from_le_bytes([low, high]));
    let words = words.as_chunks::<WORD>().0;
    let mut samples = Vec::with_capacity(block * count.min(words.len() / CHANNELS));
    for words in words.as_chunks::<CHANNELS>().0.iter().take(count) {
        for &word in words.iter().take(channels) {
            let [low, middle, high, _] = (u32::from_le_bytes(word) >> SAMPLE_AT).to_le_bytes();
            // sound of 16 bits lies in the highest ones
            samples.extend([low, middle, high].into_iter().skip(WIDEST - width));
        }
    }
    samples
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_become_samples() {
        assert!(is_aes3(0x0601_1000));
        assert!(!is_aes3(0x1601_0100));
        assert!(is_possible(24, 8) && is_possible(4, 2));
        assert!(!is_possible(2, 0) && !is_possible(18, 9) && !is_possible(8, 2));
        let word = |sample: u32, channel: u32| (0xF << 28 | sample << 4 | 1 << 3 | channel).to_le_bytes();
        let mut element = vec![0x80, 2, 0, 0b11];
        for sample in [0x12_3456, 0xFE_DCBA] {
            element.extend((0..8).flat_map(|channel| word(sample + channel, channel)));
        }
        let wide = [0x56, 0x34, 0x12, 0x57, 0x34, 0x12, 0xBA, 0xDC, 0xFE, 0xBB, 0xDC, 0xFE];
        assert_eq!(samples(&element, 6, 2), wide);
        assert_eq!(
            samples(&element, 4, 2),
            [0x34, 0x12, 0x34, 0x12, 0xDC, 0xFE, 0xDC, 0xFE]
        );
        assert_eq!(samples(&element[..element.len() - 1], 2, 1), [0x34, 0x12]);
        element[1] = 1;
        assert_eq!(samples(&element, 2, 1), [0x34, 0x12]);
        assert!(samples(&element[..3], 2, 1).is_empty());
    }
}
