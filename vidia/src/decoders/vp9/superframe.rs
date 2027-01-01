//! Several frames in one packet, VP9 bitstream specification, annex B.

const MARKER: u8 = 0b110;
const MOST_FRAMES: usize = 8;
const MOST_SIZE_BYTES: usize = 4;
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

/// The packet of some frames.
pub(super) fn join(frames: &[Vec<u8>]) -> Option<Vec<u8>> {
    let mut data = frames.concat();
    if frames.len() > 1 {
        let largest = frames.iter().map(Vec::len).max()?;
        let size_bytes = largest.max(1).ilog2() as usize / 8 + 1;
        let last = frames.len() - 1;
        if last > MOST_FRAMES - 1 || size_bytes > MOST_SIZE_BYTES {
            return None;
        }
        let marker = MARKER << 5 | ((size_bytes - 1) << 3 | last) as u8;
        data.push(marker);
        for frame in frames {
            data.extend(&frame.len().to_le_bytes()[..size_bytes]);
        }
        data.push(marker);
    }
    Some(data)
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
    fn joined_frames_are_divided_again() {
        let frames = [vec![1], vec![2; 300], vec![3, 4]];
        for count in 1..=frames.len() {
            let packet = join(&frames[..count]).unwrap();
            assert_eq!(
                split(&packet),
                (frames[..count].iter().map(Vec::as_slice).collect(), None)
            );
        }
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
