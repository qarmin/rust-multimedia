//! Ogg: packets of one link in new pages. Positions tell what is not to be played at both ends of Vorbis and Speex, for Opus the start is told by its header.

use super::{
    Cut, CutOptions,
    frames::{Renumbering, renumbered},
    select::{Piece, Sink, chosen_track, select},
};
use crate::{
    codecs::{opus, speex::head::Head},
    containers::{
        self, Demuxer,
        ogg::{OggDemuxer, PageWriter, copy_headers, set_checksum},
    },
    error::{Error, Result},
    input::Input,
    media::Codec,
    output::Output,
    samples::time_to_samples,
};

/// A page is ended behind the packet that reaches this size.
const PAGE_BYTES: usize = 4096;

struct PageSink<'w> {
    out: Output<'w>,
    writer: PageWriter,
    numbering: Option<Renumbering>,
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

    fn add(&mut self, piece: Piece<'_>) -> Result<()> {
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

pub(super) fn write(input: Input<'_>, start: u64, mut out: Output<'_>, options: &CutOptions) -> Result<Cut> {
    let mut demuxer = OggDemuxer::open(input, start)?;
    let track = chosen_track(&demuxer, options)?;
    let first = i64::try_from(time_to_samples(options.start, track.sample_rate)).unwrap_or(i64::MAX);
    demuxer.seek(track.id, track.time_base.ticks_of_samples(first, track.sample_rate))?;
    let outline = demuxer.current_outline()?;
    let header_place = out.position()?;
    copy_headers(demuxer.input(), &outline, &mut out)?;
    let mut sink = PageSink {
        out,
        writer: PageWriter::new(outline.serial, outline.first_page),
        numbering: Renumbering::new(&outline.track)?,
        codec: track.codec,
        start: first,
        shift: None,
        position: 0,
        page_bytes: 0,
        pages: 0,
    };
    let mut part = select(&mut demuxer, options, &mut sink)?;
    // The position of a single page only tells about its end.
    let is_start_lost = sink.pages == 0 && part.start > part.first;
    match track.codec {
        Codec::Vorbis if is_start_lost => {
            sink.writer.trim(part.first - part.start);
            part.start = part.first;
        }
        Codec::Speex if is_start_lost => {
            // So another one follows, with a packet that is not to be played. What comes before the start is too long to be heard.
            sink.writer.write(&mut sink.out, false)?;
            let head = Head::parse(&track.codec_config).map_err(|what| Error::damaged(what, outline.headers.start))?;
            sink.writer.add(&mut sink.out, &head.empty_packet(), sink.position)?;
            part.end = part.last;
        }
        _ => {}
    }
    sink.writer.trim(part.last - part.end);
    sink.writer.write(&mut sink.out, true)?;
    let mut out = sink.out;
    if track.codec == Codec::Opus {
        let mut page = first_page(demuxer.input(), outline.headers.start)?;
        let packet = page.get_mut(FIRST_PACKET..).unwrap_or_default();
        opus::set_skip(packet, part.hidden_at_start() as u16)
            .ok_or_else(|| Error::damaged("the header of Opus is broken", outline.headers.start))?;
        set_checksum(&mut page);
        out.overwrite(header_place, &page)?;
    }
    let tags = containers::tags_behind(demuxer.input())?;
    out.copy(demuxer.input(), tags)?;
    out.flush()?;
    Ok(part.report())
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
