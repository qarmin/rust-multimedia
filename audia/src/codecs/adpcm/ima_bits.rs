//! IMA ADPCM in WAV with 2, 3 or 5 bits for a sample. A block begins like one with 4 bits. Behind that words of 4 bytes of each channel alternate, whose codes go on from one word of a channel to its next one, the first code in the lowest bits.

use super::{
    Fault, TOO_SHORT,
    flash::{self, State},
    ima,
};

const WORD_BYTES: usize = 4;

/// How the index moves, for a code without its sign.
fn moves(bits: u8) -> &'static [i8] {
    match bits {
        // Unlike in Flash.
        3 => &[-1, -1, 1, 2],
        _ => flash::moves(bits),
    }
}

pub(super) fn decode(data: &[u8], bits: u8, outputs: &mut [&mut [i32]]) -> Result<(), Fault> {
    let (size_bits, moves) = (u32::from(bits).saturating_sub(1), moves(bits));
    let (words, _) = data.as_chunks::<WORD_BYTES>();
    let (headers, words) = words.split_at_checked(outputs.len()).ok_or(TOO_SHORT)?;
    let channels = outputs.len();
    for (channel, (out, &[low, high, index, _])) in outputs.iter_mut().zip(headers).enumerate() {
        if usize::from(index) >= ima::STEPS.len() {
            return Err(ima::WRONG_INDEX);
        }
        let mut state = State {
            sample: i16::from_le_bytes([low, high]).into(),
            index: index.into(),
        };
        let (first, rest) = out.split_first_mut().ok_or(TOO_SHORT)?;
        *first = state.sample;
        let mut words = words.iter().skip(channel).step_by(channels);
        let (mut codes, mut left) = (0_u64, 0);
        for out in rest {
            if left < u32::from(bits) {
                let word = words.next().copied().unwrap_or_default();
                codes |= u64::from(u32::from_le_bytes(word)) << left;
                left += u32::BITS;
            }
            let code = codes & ((1 << bits) - 1);
            codes >>= bits;
            left -= u32::from(bits);
            state.step(code as usize, size_bits, moves);
            *out = state.sample;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::AdpcmKind;

    #[test]
    fn codes_go_on_in_the_next_word_of_their_channel() {
        // The eleventh code of 3 bits lies in two words.
        let mut data = vec![100, 0, 10, 0, 50, 0, 10, 0];
        for (first, second) in [(1_u32 << 30, 0x8888_8888_u32), (0b1, 0), (0, 0)] {
            data.extend(first.to_le_bytes());
            data.extend(second.to_le_bytes());
        }
        let samples = AdpcmKind::ImaOf { bits: 3 }.samples_in(data.len() as u64, 2);
        assert_eq!(samples, 33);
        let (mut left, mut right) = (vec![0; 33], vec![0; 33]);
        decode(&data, 3, &mut [&mut left, &mut right]).unwrap();
        // Ten codes of 0 lead to the smallest step, the next one is 0b101.
        assert_eq!(left[..5], [100, 104, 108, 112, 115]);
        assert_eq!(left[10] - left[11], 7 / 4 + 7 / 2);
        assert_eq!(right[0], 50);
        assert_eq!(decode(&data[..7], 3, &mut [&mut left, &mut right]), Err(TOO_SHORT));
        data[2] = 89;
        assert_eq!(decode(&data, 3, &mut [&mut left, &mut right]), Err(ima::WRONG_INDEX));
    }
}
