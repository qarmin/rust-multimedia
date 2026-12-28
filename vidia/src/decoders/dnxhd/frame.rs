//! What a coded frame tells without being decoded, for programs that look for frames in damaged files.

use super::header::{Header, Rows};

/// A frame at the beginning of some data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CodedFrame {
    /// Bytes of all its coding units.
    pub size: usize,
    pub width: u32,
    pub height: u32,
    pub lines: CodedLines,
    /// `DNxHR` instead of `DNxHD`.
    pub is_of_any_size: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodedLines {
    Progressive,
    /// Both fields in one unit, which does not tell which one is shown first.
    Interlaced,
    TopFieldFirst,
    BottomFieldFirst,
}

/// The frame that `data` begins with, `None` when there is no whole one.
pub fn coded_frame(data: &[u8]) -> Option<CodedFrame> {
    let header = Header::parse(data, 0).ok()?;
    let mut size = header.size_of_unit()?;
    if header.is_field() {
        let second = Header::parse(data.get(size..)?, 0).ok()?;
        if !second.is_field() || second.rows == header.rows || second.size != header.size {
            return None;
        }
        size += second.size_of_unit()?;
    }
    let (width, height) = header.size;
    Some(CodedFrame {
        size,
        width,
        height,
        lines: match header.rows {
            Rows::TopField => CodedLines::TopFieldFirst,
            Rows::BottomField => CodedLines::BottomFieldFirst,
            Rows::All | Rows::Adaptive if header.is_interlaced() => CodedLines::Interlaced,
            Rows::All | Rows::Adaptive => CodedLines::Progressive,
        },
        is_of_any_size: header.is_of_any_size(),
    })
}
