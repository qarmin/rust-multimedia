//! Files that a transfer changed in a way that can be taken back exactly: the chunks of an answer of HTTP were stored with
//! their sizes in between, or a transfer as text put a carriage return in front of every line feed.

use std::{ops::Range, time::Duration};

use super::{Method, Outcome, RepairOptions, Repaired, repair_untransferred};
use crate::{
    containers::{Output, rewrite},
    error::Result,
    limits::Cancel,
    media::TrackKind,
};

const LINE_END: &[u8] = b"\r\n";
/// So many line feeds do not all follow a carriage return by chance.
const LEAST_LINES: usize = 32;

/// The parts of a changed file that belong to the original.
struct Original {
    parts: Vec<Range<usize>>,
    bytes: Vec<u8>,
}

impl Original {
    fn of(data: &[u8], cancel: &Cancel) -> Option<Self> {
        let parts = chunks(data).or_else(|| between_added_returns(data, cancel))?;
        let mut bytes = Vec::with_capacity(data.len());
        for part in &parts {
            bytes.extend_from_slice(data.get(part.clone())?);
        }
        Some(Self { parts, bytes })
    }

    /// Nothing is wrong with the original, so all of it is kept.
    fn whole<'a>(&self, data: &'a [u8], options: &RepairOptions) -> Result<Repaired<'a>> {
        let mut demuxer = rewrite::open(&self.bytes, options.limits, options.control.flag())?;
        let tracks = &demuxer.info().tracks;
        let videos: Vec<u32> = tracks
            .iter()
            .filter(|track| matches!(track.kind, TrackKind::Video(_)))
            .map(|track| track.id)
            .collect();
        let (mut pictures, mut others) = (0, 0);
        while let Some(packet) = demuxer.next_packet()? {
            options.control.check()?;
            let is_picture = videos.contains(&packet.track);
            pictures += u64::from(is_picture);
            others += u64::from(!is_picture);
        }
        let mut output = Output::new(data);
        for part in &self.parts {
            output.copy(part.clone());
        }
        Ok(Repaired {
            output,
            method: Method::TransferUndone,
            frames_kept: pictures,
            frames_lost: 0,
            frames_flawed: 0,
            time_taken_out: Duration::ZERO,
            frames_described: None,
            other_packets: others,
            sound_lost: Some(0),
            verified: true,
            has_guessed_settings: false,
            reference: None,
        })
    }
}

/// What the original gives when the file is one that a transfer changed.
pub(super) fn undone<'a>(data: &'a [u8], options: &RepairOptions) -> Result<Option<Outcome<'a>>> {
    let Some(original) = Original::of(data, options.control.flag()) else {
        return options.control.check().map(|()| None);
    };
    Ok(Some(match repair_untransferred(&original.bytes, options)? {
        Outcome::Intact => Outcome::Repaired(Box::new(original.whole(data, options)?)),
        Outcome::Repaired(result) => Outcome::Repaired(Box::new(Repaired {
            output: result.output.with_parts(data, &original.parts),
            method: result.method,
            ..*result
        })),
        Outcome::Unrecoverable(reason) => Outcome::Unrecoverable(reason),
        Outcome::Unsupported(reason) => Outcome::Unsupported(reason),
    }))
}

/// The content of the chunks in an answer of HTTP, with or without its header.
fn chunks(data: &[u8]) -> Option<Vec<Range<usize>>> {
    /// Those of real answers are far shorter.
    const LONGEST_HEADER: usize = 64 << 10;
    const HEADER_END: &[u8] = b"\r\n\r\n";
    let mut position = if data.starts_with(b"HTTP/1.") {
        let header = data.get(..LONGEST_HEADER).unwrap_or(data);
        memchr::memmem::find(header, HEADER_END)? + HEADER_END.len()
    } else {
        0
    };
    let mut parts = Vec::new();
    let mut is_sure = false;
    while let Some((length, start)) = chunk_size(data, position) {
        // the last size stands behind a whole chunk
        is_sure |= !parts.is_empty();
        let end = start.saturating_add(length).min(data.len());
        if length == 0 {
            return is_sure.then_some(parts);
        }
        parts.push(start..end);
        position = end;
        if !data.get(end..)?.starts_with(LINE_END) {
            break;
        }
        position += LINE_END.len();
    }
    // what follows damage stays, and other sizes in it with it
    if position < data.len() {
        parts.push(position..data.len());
    }
    is_sure.then_some(parts)
}

/// The size written at this place and where the chunk begins.
fn chunk_size(data: &[u8], position: usize) -> Option<(usize, usize)> {
    const LONGEST_LINE: usize = 256;
    const MOST_DIGITS: usize = 16;
    let rest = data.get(position..)?;
    let line = rest.get(..LONGEST_LINE).unwrap_or(rest);
    let line = line.get(..memchr::memmem::find(line, LINE_END)?)?;
    let digits = line.iter().take_while(|byte| byte.is_ascii_hexdigit()).count();
    let is_alone = matches!(line.get(digits), None | Some(b';' | b' '));
    let digits = line.get(..digits).filter(|digits| digits.len() <= MOST_DIGITS)?;
    let size = usize::from_str_radix(str::from_utf8(digits).ok()?, 16).ok()?;
    is_alone.then_some((size, position + line.len() + LINE_END.len()))
}

/// The file without the carriage returns in front of its line feeds, when each of them has one.
fn between_added_returns(data: &[u8], cancel: &Cancel) -> Option<Vec<Range<usize>>> {
    let mut parts = Vec::new();
    let mut start = 0;
    for feed in memchr::memchr_iter(b'\n', data) {
        let end = feed.checked_sub(1).filter(|&at| data.get(at) == Some(&b'\r'))?;
        parts.push(start..end);
        start = feed;
        if parts.len().is_multiple_of(1 << 16) && cancel.is_cancelled() {
            return None;
        }
    }
    parts.push(start..data.len());
    (parts.len() > LEAST_LINES).then_some(parts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn original(data: &[u8]) -> Option<Vec<u8>> {
        Original::of(data, &Cancel::default()).map(|original| original.bytes)
    }

    #[test]
    fn chunks_are_joined() {
        let whole = b"5\r\nabcde\r\n3;name=value\r\nfgh\r\n0\r\n\r\n";
        assert_eq!(original(whole).unwrap(), b"abcdefgh");
        let answer = [b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n", &whole[..]].concat();
        assert_eq!(original(&answer).unwrap(), b"abcdefgh");
        assert_eq!(original(&whole[..whole.len() - 8]).unwrap(), b"abcdefg");
        assert_eq!(
            original(b"5\r\nabcde\r\n3\r\nfghi\r\n0\r\n").unwrap(),
            b"abcdefghi\r\n0\r\n"
        );
    }

    #[test]
    fn other_files_have_no_chunks() {
        assert!(original(b"").is_none());
        assert!(original(b"5\r\nabcde").is_none());
        assert!(original(b"5\r\nabcdefgh\r\n0\r\n").is_none());
        assert!(original(b"ffffffffffffffffff\r\nabcde\r\n0\r\n").is_none());
        assert!(original(b"HTTP/1.1 200 OK\r\n\r\n\x00\x00\x00\x18ftypmp42").is_none());
    }

    #[test]
    fn added_carriage_returns_are_removed() {
        let line = b"ab\r\ncd\n";
        let lines = line.repeat(LEAST_LINES);
        let mut changed = Vec::new();
        for &byte in &lines {
            if byte == b'\n' {
                changed.push(b'\r');
            }
            changed.push(byte);
        }
        assert_eq!(original(&changed).unwrap(), lines);
        assert!(original(&lines).is_none());
        assert!(original(b"ab\r\ncd\r\n").is_none());
    }
}
