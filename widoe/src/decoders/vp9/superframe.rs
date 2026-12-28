//! Several frames in one packet, VP9 bitstream specification, annex B.

const MARKER: u8 = 0b110;
const FAULT: &str = "VP9 superframe index";

/// The frames of a packet and what is wrong with their index.
pub(super) fn split(data: &[u8]) -> (Vec<&[u8]>, Option<&'static str>) {
    let whole = (vec![data], None);
    let Some(&last) = data.last() else {
        return whole;
    };
    if last >> 5 != MARKER {
        return whole;
    }
    let count = usize::from(last & 7) + 1;
    let size_bytes = usize::from(last >> 3 & 3) + 1;
    let index_bytes = 2 + count * size_bytes;
    let Some((mut rest, index)) = data
        .len()
        .checked_sub(index_bytes)
        .map(|start| data.split_at(start))
        .filter(|(_, index)| index.first() == Some(&last))
    else {
        return (whole.0, Some(FAULT));
    };
    let mut frames = Vec::with_capacity(count);
    let mut fault = None;
    for size in index[1..=count * size_bytes].chunks_exact(size_bytes) {
        let size = size.iter().rev().fold(0, |size, &byte| size << 8 | usize::from(byte));
        let Some((frame, following)) = rest.split_at_checked(size) else {
            fault = Some(FAULT);
            break;
        };
        rest = following;
        if !frame.is_empty() {
            frames.push(frame);
        }
    }
    if rest.iter().any(|&byte| byte != 0) {
        fault = Some(FAULT);
    }
    (frames, fault)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn index_divides_a_packet() {
        let marker = 0b1100_0001;
        let packet = [1, 2, 3, marker, 1, 2, marker];
        assert_eq!(split(&packet), (vec![&[1][..], &[2, 3]], None));
        assert_eq!(split(&packet[..3]), (vec![&[1, 2, 3][..]], None));
    }

    #[test]
    fn index_that_does_not_fit_is_reported() {
        let marker = 0b1100_0001;
        assert_eq!(split(&[1, 2, 3, marker, 1, 1, marker]).1, Some(FAULT));
        assert_eq!(split(&[1, 2, 3, marker, 1, 9, marker]), (vec![&[1][..]], Some(FAULT)));
        assert_eq!(split(&[1, 2, 3, 0, 1, 2, marker]).1, Some(FAULT));
        assert_eq!(split(&[marker]).1, Some(FAULT));
    }
}
