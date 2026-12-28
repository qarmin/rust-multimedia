use alloc::vec::Vec;

use super::Syntax;

/// Where the frames of a file begin. The search for them wants several in a row, so damage in one of the first hides those in front of it.
pub(in crate::containers) struct Start<H> {
    pub(in crate::containers) place: usize,
    pub(in crate::containers) header: H,
    /// The first frame when its header has a wrong byte, with the right one in its place.
    pub(in crate::containers) mended: Option<Vec<u8>>,
}

impl<H: Copy> Start<H> {
    /// `data` begins where the first frame is expected, and the search found `header` at `place`. A file that begins inside of a frame keeps the place that was found.
    pub(in crate::containers) fn new<S: Syntax<Header = H>>(syntax: &S, data: &[u8], place: usize, header: H) -> Self {
        let found = Self {
            place,
            header,
            mended: None,
        };
        if place == 0 {
            return found;
        }
        let first = syntax.parse(data).filter(|first| syntax.is_same_stream(&header, first));
        if first.is_none_or(|first| place < syntax.bytes(&first)) {
            let model = data.get(place..).unwrap_or_default();
            if let Some((header, frame)) = mend(syntax, &header, data, place, model) {
                return Self {
                    place: 0,
                    header,
                    mended: Some(frame),
                };
            }
        }
        first.map_or(found, |header| Self {
            place: 0,
            header,
            mended: None,
        })
    }
}

/// A frame of `bytes` at the start of `data` whose header becomes one of the stream when one byte is changed. A byte of `model`, the header of another frame, is tried before all others.
pub(in crate::containers) fn mend<S: Syntax>(
    syntax: &S,
    stream: &S::Header,
    data: &[u8],
    bytes: usize,
    model: &[u8],
) -> Option<(S::Header, Vec<u8>)> {
    if bytes > S::MAX_FRAME_BYTES || !syntax.may_have_wrong_byte(data) {
        return None;
    }
    let mut frame = data.get(..bytes)?.to_vec();
    for place in 0..S::HEADER_BYTES.min(bytes) {
        let old = *frame.get(place)?;
        for value in model.get(place).copied().into_iter().chain(0..=u8::MAX) {
            *frame.get_mut(place)? = value;
            let header = syntax
                .parse(&frame)
                .filter(|header| syntax.is_same_stream(stream, header));
            if let Some(header) = header.filter(|header| syntax.bytes(header) == bytes) {
                return Some((header, frame));
            }
        }
        *frame.get_mut(place)? = old;
    }
    None
}
