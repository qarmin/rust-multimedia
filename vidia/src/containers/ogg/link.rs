//! The streams that run at the same time, up to where a chained file goes on with others.

use super::{
    page::Page,
    stream::{Header, Mapping},
};

/// Comments may hold pictures.
const MOST_HEADER_BYTES: usize = 1 << 24;

pub(super) struct Start {
    pub(super) serial: u32,
    pub(super) header: Header,
    /// The headers of Theora in the layout of Matroska, empty for others.
    pub(super) config: Vec<u8>,
}

pub(super) struct Link {
    pub(super) streams: Vec<Start>,
    /// Where the first page that starts no stream lies.
    pub(super) end: usize,
}

/// The first bytes of the headers of a codec.
#[derive(Clone, Copy)]
struct Marks {
    last: u8,
    /// Set in all of them, but in no other packet.
    all: u8,
}

const THEORA: Marks = Marks { last: 0x82, all: 0x80 };
#[cfg(feature = "convert")]
const VORBIS: Marks = Marks { last: 5, all: 1 };

/// Headers of a stream as far as they are read.
struct Unfinished {
    marks: Marks,
    packets: Vec<Vec<u8>>,
    is_done: bool,
}

impl Unfinished {
    fn new(marks: Marks) -> Self {
        Self {
            marks,
            packets: vec![Vec::new()],
            is_done: false,
        }
    }

    fn add(&mut self, page: &Page<'_>) {
        let mut segment = 0;
        while !self.is_done
            && let Some((part, next)) = page.part(segment)
        {
            segment = next;
            if let Some(packet) = self.packets.last_mut() {
                packet.extend_from_slice(part.data);
            }
            if part.is_last {
                let kind = self
                    .packets
                    .last()
                    .and_then(|packet| packet.first())
                    .copied()
                    .unwrap_or(0);
                self.is_done = kind == self.marks.last || kind & self.marks.all == 0;
                self.packets.push(Vec::new());
            }
        }
    }

    fn into_config(mut self) -> Vec<u8> {
        self.packets.retain(|packet| !packet.is_empty());
        laced(&self.packets)
    }
}

/// Headers in the layout of Matroska.
pub(super) fn laced(headers: &[Vec<u8>]) -> Vec<u8> {
    let Some((last, others)) = headers.split_last() else {
        return Vec::new();
    };
    let mut config = vec![u8::try_from(others.len()).unwrap_or(u8::MAX)];
    for packet in others {
        config.resize(config.len() + packet.len() / usize::from(u8::MAX), u8::MAX);
        config.push((packet.len() % usize::from(u8::MAX)) as u8);
    }
    for packet in others.iter().chain([last]) {
        config.extend_from_slice(packet);
    }
    config
}

/// The packet with the comments in most codecs.
#[cfg(feature = "convert")]
pub(super) fn second_packet(data: &[u8], first: &Page<'_>) -> Option<Vec<u8>> {
    let mut position = first.end();
    let mut packet = Vec::new();
    while position - first.end() < MOST_HEADER_BYTES {
        let page = Page::parse(data, position).ok()?;
        position = page.end();
        let own = Some(&page).filter(|page| page.serial == first.serial);
        if let Some((part, _)) = own.and_then(|page| page.part(0)) {
            packet.extend_from_slice(part.data);
            if part.is_last {
                return Some(packet);
            }
        }
    }
    None
}

/// The three headers of a stream of Vorbis whose first page lies here.
#[cfg(feature = "convert")]
pub(super) fn vorbis_headers(data: &[u8], first: &Page<'_>) -> Option<[Vec<u8>; 3]> {
    const COUNT: usize = 3;
    let mut headers = Unfinished::new(VORBIS);
    headers.add(first);
    let mut position = first.end();
    while !headers.is_done && position - first.end() < MOST_HEADER_BYTES {
        let page = Page::parse(data, position).ok()?;
        position = page.end();
        if page.serial == first.serial {
            headers.add(&page);
        }
    }
    headers.packets.truncate(COUNT);
    headers.packets.try_into().ok().filter(|_| headers.is_done)
}

impl Link {
    /// Reads the first pages of all streams, which stand before everything else, and the headers behind them.
    pub(super) fn read(data: &[u8], mut position: usize) -> Self {
        let mut streams = Vec::new();
        let mut unfinished: Vec<(u32, Unfinished)> = Vec::new();
        while let Ok(page) = Page::parse(data, position) {
            if !page.is_first {
                break;
            }
            position = page.end();
            let Some((part, _)) = page.part(0) else { continue };
            let header = Header::parse(part.data);
            if matches!(header.mapping, Mapping::Theora { .. }) {
                let mut headers = Unfinished::new(THEORA);
                headers.add(&page);
                unfinished.push((page.serial, headers));
            }
            streams.push(Start {
                serial: page.serial,
                header,
                config: Vec::new(),
            });
        }
        let end = position;
        while position - end < MOST_HEADER_BYTES
            && unfinished.iter().any(|(_, headers)| !headers.is_done)
            && let Ok(page) = Page::parse(data, position)
        {
            position = page.end();
            if let Some((_, headers)) = unfinished.iter_mut().find(|(serial, _)| *serial == page.serial) {
                headers.add(&page);
            }
        }
        for (serial, headers) in unfinished {
            if let Some(stream) = streams.iter_mut().find(|stream| stream.serial == serial) {
                stream.config = headers.into_config();
            }
        }
        Self { streams, end }
    }
}
