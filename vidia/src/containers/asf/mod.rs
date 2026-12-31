//! ASF (Advanced Systems Format, revision 01.20.05), the container of WMV and WMA files.

mod alignment;
mod header;
#[cfg(feature = "rewrite")]
mod index;
mod packet;
#[cfg(feature = "repair")]
mod recovery;
#[cfg(feature = "convert")]
mod story;
#[cfg(feature = "rewrite")]
mod writer;

use std::{
    borrow::Cow,
    collections::{BTreeMap, VecDeque},
};

use alignment::Alignment;
use header::{DATA_BODY, Header};
use packet::{Payload, read_cut_payloads, read_payloads, send_time};

use super::Demuxer;
use crate::{
    error::{Error, Result},
    limits::{Cancel, Limits},
    media::{MediaInfo, Packet},
};

/// A media object whose pieces are collected.
#[derive(Debug, Clone)]
struct Pending<'a> {
    object: u32,
    size: u32,
    packet: Packet<'a>,
    #[cfg(feature = "rewrite")]
    extension: &'a [u8],
}

#[derive(Debug, Clone)]
pub struct AsfDemuxer<'a> {
    data: &'a [u8],
    limits: Limits,
    cancel: Cancel,
    info: MediaInfo,
    header: Header,
    /// Number of the next packet of the file.
    next: usize,
    alignment: Alignment,
    /// By stream.
    pending: BTreeMap<u32, Option<Pending<'a>>>,
    ready: VecDeque<Result<Packet<'a>>>,
    /// Payloads of the current packet, kept for its allocation.
    payloads: Vec<Payload<'a>>,
    /// The only track that is wanted.
    selected: Option<u32>,
    /// Encryption or the end of the file was reported.
    is_finished: bool,
    /// Extensions of the packets in `ready` that are none of the errors, and that of the packet read last.
    #[cfg(feature = "rewrite")]
    extensions: VecDeque<&'a [u8]>,
    #[cfg(feature = "rewrite")]
    last_extension: &'a [u8],
}

impl<'a> AsfDemuxer<'a> {
    pub fn new(data: &'a [u8], limits: Limits, cancel: &Cancel) -> Result<Self> {
        let header = Header::parse(data, limits)?;
        if header.tracks.is_empty() {
            return Err(Error::Malformed {
                what: "ASF without streams",
                offset: 0,
            });
        }
        Ok(Self::with_header(data, limits, cancel, header))
    }

    fn with_header(data: &'a [u8], limits: Limits, cancel: &Cancel, header: Header) -> Self {
        Self {
            data,
            limits,
            cancel: cancel.clone(),
            info: MediaInfo {
                duration: header.duration,
                tracks: header.tracks.clone(),
            },
            header,
            next: 0,
            alignment: Alignment::default(),
            pending: BTreeMap::new(),
            ready: VecDeque::new(),
            payloads: Vec::new(),
            selected: None,
            is_finished: false,
            #[cfg(feature = "rewrite")]
            extensions: VecDeque::new(),
            #[cfg(feature = "rewrite")]
            last_extension: &[],
        }
    }

    /// Packets that lie in the file as a whole.
    fn count(&self) -> usize {
        let count = self.packets_in_front(self.data_end());
        self.stated_count().map_or(count, |stated| stated.min(count))
    }

    fn stated_count(&self) -> Option<usize> {
        self.header.packet_count.and_then(|count| usize::try_from(count).ok())
    }

    fn packet_data(&self, number: usize) -> &'a [u8] {
        let start = self.place(number);
        self.data
            .get(start..start.saturating_add(self.header.packet_size))
            .unwrap_or_default()
    }

    /// Reads the next packet of the file, whose finished objects wait to be handed out.
    fn read_packet(&mut self) {
        if let Some(error) = self.realign() {
            self.ready.push_back(Err(error));
            return;
        }
        let start = self.place(self.next) as u64;
        let mut payloads = std::mem::take(&mut self.payloads);
        payloads.clear();
        let result = read_payloads(self.packet_data(self.next), start, &mut payloads);
        self.next += 1;
        self.add_all(&payloads);
        self.payloads = payloads;
        if let Err(error) = result {
            self.ready.push_back(Err(error));
        }
    }

    /// Objects that are whole in the last packet of a file that ends inside of it.
    fn read_cut_packet(&mut self) {
        let start = self.place(self.next);
        let is_stated = self.stated_count().is_none_or(|count| self.next < count);
        let is_cut = start.saturating_add(self.header.packet_size) > self.data.len();
        if !is_stated || !is_cut || start >= self.data_end() {
            return;
        }
        let mut payloads = Vec::new();
        let packet = self.data.get(start..).unwrap_or_default();
        // the end of the file is reported anyway
        let _ = read_cut_payloads(packet, start as u64, &mut payloads);
        self.add_all(&payloads);
    }

    fn add_all(&mut self, payloads: &[Payload<'a>]) {
        for payload in payloads {
            let track = self.info.tracks.iter().find(|track| track.id == payload.stream);
            // the mark is only defined for video
            let is_video = track.is_some_and(|track| track.video().is_some());
            if track.is_some() && self.selected.is_none_or(|selected| selected == payload.stream) {
                self.add(payload, payload.is_key || !is_video);
            }
        }
    }

    fn add(&mut self, payload: &Payload<'a>, is_key: bool) {
        let pending = self.pending.entry(payload.stream).or_default();
        let missing = |offset| {
            Err(Error::Malformed {
                what: "ASF object with missing parts",
                offset,
            })
        };
        let limit = self.limits.max_packet_bytes;
        if payload.at == 0 {
            if let Some(cut) = pending.take() {
                self.ready.push_back(missing(cut.packet.offset));
            }
            if u64::from(payload.size) > limit {
                self.ready.push_back(Err(Error::LimitExceeded {
                    what: "packet size in bytes",
                    limit,
                }));
                return;
            }
            let time = i64::from(payload.time) - self.header.preroll;
            *pending = Some(Pending {
                object: payload.object,
                size: payload.size,
                packet: Packet {
                    track: payload.stream,
                    offset: payload.offset,
                    pts: Some(time),
                    // frames are stored with rising times whatever the order they are shown in
                    dts: Some(time),
                    key: is_key,
                    new_config: None,
                    data: Cow::Borrowed(payload.data),
                },
                #[cfg(feature = "rewrite")]
                extension: payload.extension,
            });
        } else if let Some(started) = pending {
            let fits = started.object == payload.object && started.packet.data.len() == payload.at as usize;
            if !fits {
                self.ready.push_back(missing(started.packet.offset));
                *pending = None;
                return;
            }
            started.packet.data.to_mut().extend_from_slice(payload.data);
        } else {
            // the rest of an object whose loss was reported, or whose beginning lies before the place of a search
            return;
        }
        let is_whole = |pending: &mut Pending<'a>| pending.packet.data.len() >= pending.size as usize;
        if let Some(done) = pending.take_if(is_whole) {
            self.ready.push_back(if done.packet.data.len() == done.size as usize {
                #[cfg(feature = "rewrite")]
                self.extensions.push_back(done.extension);
                Ok(done.packet)
            } else {
                Err(Error::Malformed {
                    what: "size of an ASF object",
                    offset: done.packet.offset,
                })
            });
        }
    }

    /// Reports once what is missing at the end.
    fn finish(&mut self) {
        let offset = self.data.len() as u64;
        let stated = self
            .header
            .packet_count
            .map(|count| self.place(usize::try_from(count).unwrap_or(usize::MAX)));
        let is_cut = stated.is_some_and(|end| end > self.data.len());
        if is_cut {
            self.ready.push_back(Err(Error::Truncated {
                what: "ASF data",
                offset,
            }));
            return;
        }
        for pending in self.pending.values_mut() {
            if let Some(cut) = pending.take() {
                let offset = cut.packet.offset;
                self.ready.push_back(Err(Error::Truncated {
                    what: "ASF object",
                    offset,
                }));
            }
        }
    }
}

impl<'a> Demuxer<'a> for AsfDemuxer<'a> {
    fn boxed_clone(&self) -> Box<dyn Demuxer<'a> + Send + 'a> {
        Box::new(self.clone())
    }

    fn info(&self) -> &MediaInfo {
        &self.info
    }

    fn structure_errors(&self) -> &[Error] {
        &[]
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'a>>> {
        loop {
            if let Some(ready) = self.ready.pop_front() {
                #[cfg(feature = "rewrite")]
                if ready.is_ok() {
                    self.last_extension = self.extensions.pop_front().unwrap_or_default();
                }
                return ready.map(Some);
            }
            if self.is_finished {
                return Ok(None);
            }
            if self.header.is_encrypted {
                self.is_finished = true;
                return Err(Error::Unsupported("encrypted ASF".to_owned()));
            }
            self.cancel.check()?;
            if self.next < self.count() {
                self.read_packet();
            } else {
                self.is_finished = true;
                self.read_cut_packet();
                self.finish();
            }
        }
    }

    fn rewind(&mut self) {
        self.next = 0;
        self.alignment = Alignment::default();
        self.pending.clear();
        self.ready.clear();
        #[cfg(feature = "rewrite")]
        self.extensions.clear();
        self.selected = None;
        self.is_finished = false;
    }

    fn seek(&mut self, track: u32, pts: i64) -> Result<()> {
        self.rewind();
        self.selected = Some(track);
        let time = pts.saturating_add(self.header.preroll);
        // packets are sent before their contents are shown, so the search begins behind the wanted time
        let (mut low, mut high) = (0, self.count());
        while low < high {
            let middle = low.midpoint(high);
            if send_time(self.packet_data(middle)).is_none_or(|sent| i64::from(sent) <= time) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        let mut payloads = Vec::new();
        for number in (0..low).rev() {
            self.cancel.check()?;
            payloads.clear();
            let _ = read_payloads(self.packet_data(number), 0, &mut payloads);
            let is_target = |payload: &Payload<'_>| {
                payload.stream == track && payload.is_key && payload.at == 0 && i64::from(payload.time) <= time
            };
            if payloads.iter().any(is_target) {
                self.next = number;
                self.read_packet();
                let is_target = |packet: &Packet<'_>| packet.key && packet.pts.is_some_and(|time| time <= pts);
                let is_pending = self
                    .pending
                    .values()
                    .flatten()
                    .any(|pending| is_target(&pending.packet));
                let last = self.ready.iter().rposition(|ready| ready.as_ref().is_ok_and(is_target));
                let dropped = if is_pending {
                    self.ready.len()
                } else {
                    last.unwrap_or(0)
                };
                #[cfg_attr(
                    not(feature = "rewrite"),
                    expect(unused_variables, reason = "counted for the new file")
                )]
                let packets = self.ready.drain(..dropped).flatten().count();
                #[cfg(feature = "rewrite")]
                self.extensions.drain(..packets);
                break;
            }
        }
        Ok(())
    }
}
