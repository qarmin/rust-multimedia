//! Ogg: packets of one link in new pages, and of several links as a chain. Positions tell what is not to be played at both ends of Vorbis and Speex, for Opus the start is told by its header. The frames of FLAC at both ends are made shorter.

#[cfg(feature = "flac")]
use super::flac_ends::FrameEnds;
use super::{
    Cut, CutOptions,
    frames::{Renumbering, renumbered},
    select::{Part, Piece, Sink, chosen_track, select_between, wanted_ticks},
    starts_too_late,
};
#[cfg(feature = "flac")]
use crate::{
    codecs::flac::{FrameDecoder, StreamFormat, StreamInfo},
    samples::AudioBuffer,
};
use crate::{
    codecs::{opus, speex::head::Head},
    containers::{
        self, ContainerFormat, Demuxer,
        ogg::{OggDemuxer, Outline, PageWriter, copy_headers, set_checksum},
    },
    error::{Error, Result},
    input::Input,
    media::{Codec, Packet, Track},
    output::Output,
    problem::Problems,
};

/// A page is ended behind the packet that reaches this size.
const PAGE_BYTES: usize = 4096;

/// Shortens the frames of FLAC at both ends.
#[cfg(feature = "flac")]
struct Shortening {
    ends: FrameEnds,
    format: StreamFormat,
    decoder: FrameDecoder,
    samples: AudioBuffer,
}

#[cfg(feature = "flac")]
impl Shortening {
    fn new(track: &Track, options: &CutOptions) -> Result<Option<Self>> {
        if track.codec != Codec::Flac {
            return Ok(None);
        }
        Ok(Some(Self {
            ends: FrameEnds::new(options, track.sample_rate),
            format: StreamInfo::parse(&track.codec_config, 0)?.format,
            decoder: FrameDecoder::default(),
            samples: AudioBuffer::default(),
        }))
    }

    fn apply(&mut self, piece: &mut Piece<'_>, numbering: &mut Renumbering) {
        let len = usize::try_from(piece.duration).unwrap_or(usize::MAX);
        if self.ends.part_of(piece.time, len) == (0..len) {
            return;
        }
        // A damaged frame stays as it is.
        let decoded = self
            .decoder
            .decode(&piece.data, Some(self.format), None, &mut self.samples);
        if decoded.is_err() || self.samples.len() != len {
            return;
        }
        let part = self.ends.part_of(piece.time, len);
        let part = self.ends.shorten(&mut piece.data, &self.samples, part, numbering);
        piece.time += part.start as i64;
        piece.duration = part.len() as u64;
    }
}

struct PageSink<'w> {
    out: Output<'w>,
    writer: PageWriter,
    numbering: Option<Renumbering>,
    #[cfg(feature = "flac")]
    shortening: Option<Shortening>,
    codec: Codec,
    /// First sample of the wanted part.
    start: i64,
    /// Position of the time 0 of the old file, known from the first packet on.
    shift: Option<i64>,
    /// End of the last packet.
    position: i64,
    page_bytes: usize,
    pages: u32,
}

impl Sink for PageSink<'_> {
    fn most_hidden(&self) -> u32 {
        match self.codec {
            // What the field of the header can tell.
            Codec::Opus => u16::MAX.into(),
            Codec::Vorbis | Codec::Speex => u32::MAX,
            _ => 0,
        }
    }

    fn hides_end(&self) -> bool {
        self.most_hidden() > 0
    }

    fn add(
        &mut self,
        #[cfg_attr(
            not(feature = "flac"),
            expect(unused_mut, reason = "only frames of FLAC are shortened")
        )]
        mut piece: Piece<'_>,
    ) -> Result<()> {
        #[cfg(feature = "flac")]
        if let (Some(shortening), Some(numbering)) = (&mut self.shortening, &mut self.numbering) {
            shortening.apply(&mut piece, numbering);
        }
        // Not earlier, because the last page has to be marked. The first one tells by its position how much of its sound is not played, which has to end in it.
        if self.position > 0 && (self.page_bytes >= PAGE_BYTES || self.pages == 0) {
            self.writer.write(&mut self.out, false)?;
            self.pages += 1;
            self.page_bytes = 0;
        }
        let shift = *self.shift.get_or_insert(match self.codec {
            Codec::Vorbis | Codec::Speex => -self.start,
            _ => -piece.time,
        });
        self.position = piece.end() + shift;
        self.page_bytes += piece.data.len();
        let packet = renumbered(&mut self.numbering, piece.data, piece.offset)?;
        self.writer.add(&mut self.out, &packet, self.position)
    }
}

/// One link of a chain as if the file had no other one. Times stay those of the whole chain.
struct OneLink<'d, 'a> {
    demuxer: &'d mut OggDemuxer<'a>,
    link: usize,
    /// When its sound begins.
    start: i64,
    track: Track,
}

impl Demuxer for OneLink<'_, '_> {
    fn format(&self) -> ContainerFormat {
        self.demuxer.format()
    }

    fn source_size(&self) -> u64 {
        self.demuxer.source_size()
    }

    fn tracks(&self) -> &[Track] {
        std::slice::from_ref(&self.track)
    }

    fn next_packet(&mut self) -> Result<Option<Packet<'_>>> {
        let packet = self.demuxer.next_packet_of(self.link)?;
        Ok(packet.map(|packet| Packet {
            new_track: None,
            ..packet
        }))
    }

    fn seek(&mut self, track: u32, time: i64) -> Result<()> {
        // What lies in front of it belongs to the link before.
        let time = if self.link > 0 { time.max(self.start) } else { time };
        self.demuxer.seek(track, time)
    }

    fn take_problems(&mut self) -> Problems {
        self.demuxer.take_problems()
    }
}

pub(super) fn write(input: Input<'_>, start: u64, mut out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let mut demuxer = OggDemuxer::open(input, start)?;
    let track = chosen_track(&demuxer, options)?;
    let (wanted_start, wanted_end) = wanted_ticks(&track, options);
    let spans = demuxer.spans();
    let is_chain = spans.len() > 1;
    let mut whole: Option<Cut> = None;
    for (link, span) in spans.into_iter().enumerate() {
        options.control.cancel.check()?;
        if is_chain && (span.is_empty() || span.end <= wanted_start || span.start >= wanted_end) {
            continue;
        }
        let outline = demuxer.outline(link)?;
        let outline = outline.ok_or_else(|| Error::damaged("the file has no stream", start))?;
        let described = |track: &Track| (track.codec, track.sample_rate, track.channels, track.time_base);
        if described(&outline.track) != described(&track) {
            let error = Error::unsupported("cutting where the description of the sound changes");
            return Err(error.at_offset(outline.headers.start));
        }
        let mut one = OneLink {
            demuxer: &mut demuxer,
            link,
            start: span.start,
            track: Track {
                id: track.id,
                ..outline.track.clone()
            },
        };
        // Also for the time of the first packet, by which the choice knows that nothing precedes it.
        one.seek(track.id, span.start)?;
        let from = if link > 0 {
            wanted_start.max(span.start)
        } else {
            wanted_start
        };
        let part = write_link(&mut one, &outline, (from, wanted_end), &mut out, options)?.report();
        whole = Some(match whole {
            Some(before) => Cut {
                wanted_end: part.wanted_end,
                end: part.end,
                packets: before.packets + part.packets,
                ..before
            },
            None => part,
        });
    }
    let whole = whole.ok_or_else(starts_too_late)?;
    let tags = containers::tags_behind(demuxer.input())?;
    out.copy(demuxer.input(), tags)?;
    out.flush()?;
    Ok(whole)
}

/// Writes the wanted part of a link with its headers.
fn write_link(
    one: &mut OneLink<'_, '_>,
    outline: &Outline,
    (first, end): (i64, i64),
    out: &mut Output<'_>,
    options: &CutOptions,
) -> Result<Part> {
    let codec = outline.track.codec;
    let header_place = out.position()?;
    copy_headers(one.demuxer.input(), outline, out)?;
    let mut sink = PageSink {
        out: out.lend(),
        writer: PageWriter::new(outline.serial, outline.first_page),
        numbering: Renumbering::new(&outline.track)?,
        #[cfg(feature = "flac")]
        shortening: Shortening::new(&outline.track, options)?,
        codec,
        start: first,
        shift: None,
        position: 0,
        page_bytes: 0,
        pages: 0,
    };
    let mut part = select_between(one, options, (first, end), &mut sink)?;
    #[cfg(feature = "flac")]
    if let Some(shortening) = &sink.shortening {
        part.first += shortening.ends.before;
        part.start += shortening.ends.before;
        part.last -= shortening.ends.behind;
        part.end -= shortening.ends.behind;
    }
    // The position of a single page only tells about its end.
    let is_start_lost = sink.pages == 0 && part.start > part.first;
    match codec {
        Codec::Vorbis if is_start_lost => {
            sink.writer.trim(part.first - part.start);
            part.start = part.first;
        }
        Codec::Speex if is_start_lost => {
            // So another one follows, with a packet that is not to be played. What comes before the start is too long to be heard.
            sink.writer.write(&mut sink.out, false)?;
            let head =
                Head::parse(&outline.track.codec_config).map_err(|what| Error::damaged(what, outline.headers.start))?;
            sink.writer.add(&mut sink.out, &head.empty_packet(), sink.position)?;
            part.end = part.last;
        }
        _ => {}
    }
    sink.writer.trim(part.last - part.end);
    sink.writer.write(&mut sink.out, true)?;
    drop(sink);
    if codec == Codec::Opus {
        let mut page = first_page(one.demuxer.input(), outline.headers.start)?;
        let packet = page.get_mut(FIRST_PACKET..).unwrap_or_default();
        opus::set_skip(packet, part.hidden_at_start() as u16)
            .ok_or_else(|| Error::damaged("the header of Opus is broken", outline.headers.start))?;
        set_checksum(&mut page);
        out.overwrite(header_place, &page)?;
    }
    Ok(part)
}

/// Of a page with one segment.
const FIRST_PACKET: usize = 28;

/// The first page, which holds nothing but the short header of the codec.
fn first_page(input: &mut Input<'_>, offset: u64) -> Result<Vec<u8>> {
    const WHAT: &str = "the first page";
    let start = input.exactly(offset, FIRST_PACKET, WHAT)?;
    let len = start.last().map_or(0, |&len| usize::from(len));
    Ok(input.exactly(offset, FIRST_PACKET + len, WHAT)?.to_vec())
}
