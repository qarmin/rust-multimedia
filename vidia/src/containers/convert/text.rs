//! Subtitles that are only text, which Matroska keeps as it is and MP4 with a length and descriptions around it.

use std::{borrow::Cow, iter};

use super::styled;
use crate::containers::rewrite::{Details, NewPacket};

/// What the packets of a track of text look like.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TextFormat {
    /// UTF-8 and nothing else.
    Plain,
    /// A line of `SubStation` Alpha as Matroska keeps it: eight fields, then the text with its commands.
    SubStation,
    /// The text of a cue of `WebVTT`.
    WebCue,
    /// The same as `WebM` keeps it, behind a line with its name and one with its place on the screen.
    WebBlock,
    /// The same in the boxes of ISO/IEC 14496-30: every cue that is shown for the time of the packet, or a box for silence.
    WebBoxes,
    /// 3GPP TS 26.245 section 5.17. Without a break between the packets, so that empty ones stand for silence.
    Timed,
    /// The same, but the titles of chapters, which are read from another place.
    Chapters,
}

/// Bytes of all subtitles of a file, as an index can name the same ones any number of times.
pub(crate) const MOST_TEXT: usize = 1 << 26;
/// Bytes of the length in front of timed text.
const LENGTH: usize = size_of::<u16>();

/// The words in a packet, `None` when it is damaged.
pub(crate) fn text_of(data: &[u8], format: TextFormat) -> Option<String> {
    const UTF16: &[u8] = &[0xFE, 0xFF];
    let as_it_is = || String::from_utf8_lossy(data);
    match format {
        TextFormat::Plain => return Some(as_it_is().into_owned()),
        TextFormat::SubStation => return styled::text_of_line(&as_it_is()),
        TextFormat::WebCue => return Some(styled::text_of_cue(&as_it_is())),
        TextFormat::WebBlock => return as_it_is().splitn(3, '\n').nth(2).map(styled::text_of_cue),
        TextFormat::WebBoxes => return Some(text_of_boxes(data)),
        TextFormat::Timed | TextFormat::Chapters => {}
    }
    let (length, rest) = data.split_first_chunk::<LENGTH>()?;
    let text = rest.get(..usize::from(u16::from_be_bytes(*length)))?;
    let Some(wide) = text.strip_prefix(UTF16) else {
        return Some(String::from_utf8_lossy(text).into_owned());
    };
    let units: Vec<_> = wide
        .as_chunks::<2>()
        .0
        .iter()
        .map(|unit| u16::from_be_bytes(*unit))
        .collect();
    Some(String::from_utf16_lossy(&units))
}

fn text_of_boxes(data: &[u8]) -> String {
    let cues = boxes(data).filter(|(name, _)| name == b"vttc");
    let texts = cues.flat_map(|(_, cue)| boxes(cue)).filter(|(name, _)| name == b"payl");
    let texts = texts.map(|(_, text)| styled::text_of_cue(&String::from_utf8_lossy(text)));
    texts.collect::<Vec<_>>().join("\n")
}

/// Names and contents, up to the first one that is damaged.
fn boxes(mut rest: &[u8]) -> impl Iterator<Item = ([u8; 4], &[u8])> {
    iter::from_fn(move || {
        let (size, named) = rest.split_first_chunk::<4>()?;
        let (name, _) = named.split_first_chunk::<4>()?;
        let size = u32::from_be_bytes(*size) as usize;
        let content = rest.get(size_of::<[u32; 2]>()..size)?;
        rest = rest.get(size..)?;
        Some((*name, content))
    })
}

fn timed(text: &str) -> Vec<u8> {
    let most = usize::from(u16::MAX);
    let end = (0..=most.min(text.len())).rev().find(|&at| text.is_char_boundary(at));
    let text = text.get(..end.unwrap_or(0)).unwrap_or_default();
    let mut data = (text.len() as u16).to_be_bytes().to_vec();
    data.extend_from_slice(text.as_bytes());
    data
}

/// Takes the packets of a track from one format to the other.
#[derive(Debug, Clone)]
pub(super) struct TextWay {
    pub(super) from: TextFormat,
    pub(super) to: TextFormat,
    /// Where the text of the new file ends so far, in its ticks.
    end: i64,
}

impl TextWay {
    pub(super) const fn new(from: TextFormat, to: TextFormat) -> Self {
        Self { from, to, end: 0 }
    }

    /// The packets that a packet becomes, whose times are those of the new file already.
    pub(super) fn convert(&mut self, packet: &NewPacket<'_>) -> Vec<NewPacket<'static>> {
        let text = text_of(&packet.data, self.from).filter(|text| !text.is_empty());
        let (Some(text), Some(start)) = (text, packet.pts) else {
            return Vec::new();
        };
        let start = start.max(0);
        let end = packet.details.end.filter(|&end| end > start);
        let new = |start: i64, end: Option<i64>, data: Vec<u8>| NewPacket {
            track: packet.track,
            key: true,
            pts: Some(start),
            dts: Some(start),
            config: None,
            data: Cow::Owned(data),
            details: Details {
                end,
                extras: Vec::new(),
            },
            unwanted: (0, 0),
            is_spliced: false,
        };
        if self.to != TextFormat::Timed {
            return vec![new(start, end, text.into_bytes())];
        }
        let text = if self.from == TextFormat::Plain {
            styled::without_marks(&text)
        } else {
            text
        };
        let silence = (self.end < start).then(|| new(self.end, Some(start), timed("")));
        self.end = end.unwrap_or(start);
        silence.into_iter().chain([new(start, end, timed(&text))]).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn packet(start: i64, end: i64, data: &[u8]) -> NewPacket<'_> {
        NewPacket {
            track: 1,
            key: true,
            pts: Some(start),
            dts: Some(start),
            config: None,
            data: Cow::Borrowed(data),
            details: Details {
                end: Some(end),
                extras: Vec::new(),
            },
            unwanted: (0, 0),
            is_spliced: false,
        }
    }

    #[test]
    fn silence_stands_between_timed_texts() {
        let mut way = TextWay::new(TextFormat::Plain, TextFormat::Timed);
        let mut packets = way.convert(&packet(5, 9, b"ab"));
        packets.extend(way.convert(&packet(9, 12, b"c")));
        packets.extend(way.convert(&packet(20, 21, b"d")));
        let found: Vec<_> = packets
            .iter()
            .map(|packet| (packet.pts.unwrap(), &*packet.data))
            .collect();
        let empty = &[0, 0][..];
        assert_eq!(
            found,
            [
                (0, empty),
                (5, b"\0\x02ab"),
                (9, b"\0\x01c"),
                (12, empty),
                (20, b"\0\x01d")
            ]
        );

        let mut back = TextWay::new(TextFormat::Timed, TextFormat::Plain);
        let texts: Vec<_> = packets.iter().flat_map(|packet| back.convert(packet)).collect();
        let found: Vec<_> = texts
            .iter()
            .map(|packet| (packet.pts.unwrap(), &*packet.data))
            .collect();
        assert_eq!(found, [(5, &b"ab"[..]), (9, b"c"), (20, b"d")]);
    }

    #[test]
    fn cues_in_boxes_are_read() {
        let boxed = |name: &[u8; 4], content: &[u8]| {
            let size = (8 + content.len() as u32).to_be_bytes();
            [&size[..], name, content].concat()
        };
        let cue = |text: &[u8]| boxed(b"vttc", &[boxed(b"iden", b"1"), boxed(b"payl", text)].concat());
        let two = [cue(b"<i>a</i>"), cue(b"b &amp; c")].concat();
        let read = |data: &[u8]| text_of(data, TextFormat::WebBoxes).unwrap();
        assert_eq!(read(&two), "a\nb & c");
        assert_eq!(read(&two[..two.len() - 1]), "a");
        assert_eq!(read(&boxed(b"vtte", b"")), "");
        assert_eq!(read(&[0, 0, 0, 3, b'v', b't', b't', b'c', 0]), "");
    }

    #[test]
    fn text_of_two_bytes_and_broken_lengths() {
        let wide = text_of(&[0, 6, 0xFE, 0xFF, 1, 5, 0, b'a', 9], TextFormat::Timed);
        assert_eq!(wide.as_deref(), Some("ąa"));
        assert_eq!(text_of(&[0, 6, b'a'], TextFormat::Timed), None);
        assert_eq!(timed(&"ą".repeat(40_000)).len(), 2 + 65_534);
    }
}
