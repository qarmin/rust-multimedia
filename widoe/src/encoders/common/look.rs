//! What a stream says about the look of its pictures besides their size.

/// Told in the stream itself, so that it can be the same as in another one that it is put together with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Look {
    /// Width and height of a pixel, when it is told.
    pub pixel_aspect: Option<(u16, u16)>,
    pub full_range: bool,
    /// Primaries, transfer and matrix by the numbers of ITU-T H.273, when they are told.
    pub color_codes: Option<[u8; 3]>,
    /// Pictures that the other stream has a decoder keep back, so that it need not change its mind between both.
    pub kept_back: u32,
}

impl Look {
    /// The look when only the kind of the colours is known. Players take BT.601 or BT.709 by the size of the picture when none is told.
    pub const fn of_colors(full_range: bool, color_codes: [u8; 3]) -> Self {
        Self {
            pixel_aspect: None,
            full_range,
            color_codes: Some(color_codes),
            kept_back: 0,
        }
    }
}
