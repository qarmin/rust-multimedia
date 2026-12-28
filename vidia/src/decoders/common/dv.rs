//! How a frame of DV begins.

const BLOCK: usize = 80;

/// Whether the blocks behind the header of a frame are there, SMPTE ST 314 section 4.3.1: two with time codes and three
/// that describe the pictures. The header itself may be damaged, and some programs leave the kinds of the other blocks out.
pub fn is_frame(data: &[u8]) -> bool {
    const TIME_CODES: u8 = 1;
    /// Number of a block within its kind, and the kind where it can be relied on.
    const NUMBERS: [(u8, Option<u8>); 5] = [
        (0, Some(TIME_CODES)),
        (1, Some(TIME_CODES)),
        (0, None),
        (1, None),
        (2, None),
    ];
    NUMBERS.iter().zip(1..).all(|(&(number, kind), block)| {
        let id = data.get(block * BLOCK..).and_then(|block| block.first_chunk::<3>());
        id.is_some_and(|id| kind.is_none_or(|kind| id[0] >> 5 == kind) && id[1] >> 4 == 0 && id[2] == number)
    })
}
