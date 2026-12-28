//! The packet with comments in the headers of Ogg.

use std::{io::Cursor, ops::Range};

use super::{
    super::plan::{Data, Splice},
    outer::keep,
};
use crate::{
    containers::ogg::{
        page::{self, Page, Piece, SEQUENCE},
        writer::{PageWriter, set_checksum},
    },
    error::{Error, Result},
    input::Input,
    output::Output,
    problem::Problems,
    tags::{
        TagEdit,
        data::{Parts, Shared},
        store::apply,
        vorbis_comment::VorbisComment,
    },
};

const VORBIS: &[u8] = b"\x01vorbis";
const VORBIS_COMMENTS: &[u8] = b"\x03vorbis";
const OPUS: &[u8] = b"OpusHead";
const OPUS_COMMENTS: &[u8] = b"OpusTags";
/// Its comments are a packet of their own, without a name in front.
const SPEEX: &[u8] = b"Speex   ";
const FLAC: &[u8] = b"\x7fFLAC";
const OLD_FLAC: &[u8] = b"fLaC";
const FLAC_IS_LAST: u8 = 0x80;
const FLAC_COMMENTS: u8 = 4;
const FLAC_PICTURE: u8 = 6;
/// Where the first packet tells how many headers follow.
const FLAC_COUNT: Range<usize> = 7..9;
const FLAC_HEADER_BYTES: usize = 4;
/// Set in the first byte behind the comments of Opus when what follows is to be kept.
const OPUS_KEEP: u8 = 1;
/// Room for later changes behind the comments of Vorbis and Opus.
const NEW_ROOM: usize = 1024;
/// Whose numbers can change. The usual pages of 4 KiB reach it after 16 GiB.
const MAX_PAGES: usize = 1 << 22;
const MAX_HEADER_BYTES: usize = 1 << 28;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Codec {
    Vorbis,
    Flac,
    Opus,
    Speex,
}

pub(super) struct OggFile {
    codec: Codec,
    serial: u32,
    /// The page and the packet with the first header.
    first: (Page, Piece),
    /// Pages of the headers behind the first one.
    place: Range<u64>,
    pages: u32,
    /// All headers but the first, the comments, and pictures of FLAC.
    packets: Vec<Shared>,
    /// What follows the comments of Opus and is to be kept.
    kept: Shared,
    /// Bytes of the first packet that are used.
    used: usize,
    /// Pages of other streams stand between those of the headers.
    is_mixed: bool,
    /// FLAC as it was put into Ogg before the mapping was settled, which counts no headers.
    is_old: bool,
    /// What the old form has behind the first packet, in front of the comments.
    description: Option<Shared>,
    pub(super) tag: VorbisComment,
}

impl OggFile {
    pub(super) fn open(input: &mut Input<'_>, start: u64, problems: &mut Problems) -> Result<Self> {
        let broken = |offset| Error::damaged("a page with headers is broken", offset);
        let mut offset = start;
        let mut is_old = false;
        let (codec, first_page, first_piece) = loop {
            let page = page::read(input, offset)?.ok_or_else(|| broken(offset))?;
            if !page.is_first() {
                return Err(Error::unsupported("tags of this codec in Ogg"));
            }
            offset = page.end();
            let Some(piece) = page.pieces().next() else { continue };
            let packet = input.exactly(piece.offset, piece.len, "a header")?;
            if packet.starts_with(VORBIS) {
                break (Codec::Vorbis, page, piece);
            }
            if packet.starts_with(OPUS) {
                break (Codec::Opus, page, piece);
            }
            if packet.starts_with(SPEEX) {
                break (Codec::Speex, page, piece);
            }
            is_old = packet.starts_with(OLD_FLAC);
            if is_old || packet.starts_with(FLAC) {
                break (Codec::Flac, page, piece);
            }
        };
        let serial = first_page.serial;
        let mut place = None::<Range<u64>>;
        let mut pages = 0;
        let mut is_mixed = false;
        let mut packets = Vec::new();
        let mut partial = Vec::new();
        let first_packet = input.exactly(first_piece.offset, first_piece.len, "a header")?;
        let is_last = |kind: &u8| kind & FLAC_IS_LAST != 0;
        let mut is_done = is_old && first_packet.get(OLD_FLAC.len()).is_some_and(is_last);
        while !is_done {
            let page = page::read(input, offset)?.ok_or_else(|| broken(offset))?;
            offset = page.end();
            if page.serial != serial {
                is_mixed |= place.is_some();
                continue;
            }
            pages += 1;
            place.get_or_insert(page.offset..0).end = offset;
            for piece in page.pieces() {
                if is_done {
                    return Err(Error::unsupported("sound in a page with headers of Ogg"));
                }
                partial.extend_from_slice(input.exactly(piece.offset, piece.len, "a header")?);
                if partial.len() > MAX_HEADER_BYTES {
                    return Err(Error::limit("the size of a header", MAX_HEADER_BYTES).at_offset(page.offset));
                }
                if piece.is_end {
                    packets.push(Shared::from(std::mem::take(&mut partial)));
                    is_done = match codec {
                        Codec::Vorbis => packets.len() == 2,
                        Codec::Opus | Codec::Speex => true,
                        Codec::Flac => packets
                            .last()
                            .and_then(|packet| packet.bytes().first())
                            .is_none_or(|kind| kind & FLAC_IS_LAST != 0),
                    };
                }
            }
        }
        let place = place.unwrap_or(offset..offset);
        // Otherwise it is in the first packet.
        let has_description = is_old && first_piece.len == OLD_FLAC.len() && !packets.is_empty();
        let description = has_description.then(|| packets.remove(0));
        if is_old && packets.is_empty() {
            // Nobody wrote comments: no name of a program and no fields.
            packets.push(Shared::from([&[FLAC_COMMENTS, 0, 0, 8][..], &[0; 8]].concat()));
        }
        if packets.is_empty() {
            return Err(broken(offset));
        }
        let whole = packets.remove(0);
        let first = whole.bytes();
        let comments = match codec {
            Codec::Vorbis => first.strip_prefix(VORBIS_COMMENTS),
            Codec::Opus => first.strip_prefix(OPUS_COMMENTS),
            Codec::Speex => Some(first),
            Codec::Flac => first
                .split_at_checked(FLAC_HEADER_BYTES)
                .filter(|(header, _)| header.first().is_some_and(|kind| kind & !FLAC_IS_LAST == FLAC_COMMENTS))
                .map(|(_, comments)| comments),
        };
        let comments =
            comments.ok_or_else(|| Error::damaged("the comments of an Ogg stream are missing", place.start))?;
        let read = VorbisComment::parse(&whole.part(comments), place.start, codec == Codec::Flac);
        let read = keep(read, problems)?;
        let is_readable = read.is_some();
        let mut tag = read.unwrap_or_else(|| VorbisComment::new(codec == Codec::Flac));
        let used = first.len();
        let kept = comments
            .get(tag.render().len()..)
            .filter(|kept| {
                is_readable && codec == Codec::Opus && kept.first().is_some_and(|flags| flags & OPUS_KEEP != 0)
            })
            .unwrap_or_default();
        let kept = whole.part(kept);
        if let Some(pictures) = &mut tag.blocks {
            let is_picture = |packet: &mut Shared| {
                packet
                    .bytes()
                    .first()
                    .is_some_and(|kind| kind & !FLAC_IS_LAST == FLAC_PICTURE)
            };
            for packet in packets.extract_if(.., is_picture) {
                let picture = packet.bytes().get(FLAC_HEADER_BYTES..).unwrap_or_default();
                pictures.push(packet.part(picture).into());
            }
        }
        Ok(Self {
            codec,
            serial,
            place,
            pages,
            kept,
            used,
            first: (first_page, first_piece),
            is_mixed,
            is_old,
            description,
            tag,
            packets,
        })
    }

    pub(super) fn edit(mut self, input: &mut Input<'_>, edit: &TagEdit) -> Result<Vec<Splice>> {
        if self.is_mixed {
            return Err(Error::unsupported(
                "writing tags into Ogg whose headers are mixed with other streams",
            ));
        }
        let cancel = input.control().cancel.clone();
        apply(&mut self.tag, edit, &cancel)?;
        let mut splices = Vec::new();
        let mut packets: Vec<_> = self.description.take().map(Parts::from).into_iter().collect();
        packets.push(self.comments());
        if self.codec == Codec::Flac {
            let pictures = self.tag.blocks.take().unwrap_or_default();
            packets.extend(pictures.iter().map(|picture| flac_block(FLAC_PICTURE, picture)));
        }
        packets.extend(self.packets.drain(..).map(Parts::from));
        if self.codec == Codec::Flac {
            splices.push(self.announce_headers(input, packets.len())?);
        }
        let mut data = Cursor::new(Vec::new());
        let mut out = Output::new(&mut data, input.control().cancel.clone());
        // The page with the first header has the number 0.
        let mut writer = PageWriter::new(self.serial, 1);
        let last = packets.len();
        for (packet, number) in packets.iter().zip(1..) {
            let packet = packet.joined(&cancel)?;
            match packet.bytes().split_first() {
                Some((kind, rest)) if self.codec == Codec::Flac => {
                    let mark = if number == last { FLAC_IS_LAST } else { 0 };
                    let mut packet = Vec::with_capacity(packet.bytes().len());
                    packet.push(kind & !FLAC_IS_LAST | mark);
                    cancel.copy(rest, &mut packet)?;
                    writer.add(&mut out, &packet, 0)?;
                }
                _ => writer.add(&mut out, packet.bytes(), 0)?,
            }
        }
        writer.write(&mut out, false)?;
        let more_pages = writer.sequence().wrapping_sub(1).wrapping_sub(self.pages);
        if more_pages != 0 {
            self.renumber(input, more_pages, &mut splices)?;
        }
        splices.push(Splice::new(self.place, data.into_inner().into()));
        Ok(splices)
    }

    fn comments(&self) -> Parts {
        let comments = self.tag.render();
        let mut packet = Parts::default();
        match self.codec {
            Codec::Opus if !self.kept.bytes().is_empty() => {
                packet.push(OPUS_COMMENTS);
                packet.append(&comments);
                packet.push_shared(&self.kept);
            }
            Codec::Vorbis | Codec::Opus => {
                if self.codec == Codec::Opus {
                    packet.push(OPUS_COMMENTS);
                    packet.append(&comments);
                } else {
                    packet.push(VORBIS_COMMENTS);
                    packet.append(&comments);
                    packet.push(&[1]);
                }
                // Decoders ignore zeros behind the comments.
                packet.push_zeros(self.used.checked_sub(packet.len()).unwrap_or(NEW_ROOM));
            }
            // Nothing says that something may follow them.
            Codec::Speex => packet.append(&comments),
            Codec::Flac => return flac_block(FLAC_COMMENTS, &comments),
        }
        packet
    }

    /// The first page of FLAC with another number of headers, which the old form does not count.
    fn announce_headers(&self, input: &mut Input<'_>, count: usize) -> Result<Splice> {
        let (page, piece) = &self.first;
        let mut data = input.exactly(page.offset, page.bytes(), "a page")?.to_vec();
        let packet = data.get_mut((piece.offset - page.offset) as usize..);
        if self.is_old {
            if piece.len > OLD_FLAC.len()
                && let Some(kind) = packet.and_then(|packet| packet.get_mut(OLD_FLAC.len()))
            {
                *kind &= !FLAC_IS_LAST;
            }
        } else if let Some(field) = packet.and_then(|packet| packet.get_mut(FLAC_COUNT)) {
            field.copy_from_slice(&u16::try_from(count).unwrap_or(0).to_be_bytes());
        }
        set_checksum(&mut data);
        Ok(Splice::new(page.offset..page.end(), data.into()))
    }

    /// Changes the numbers of all pages behind the headers, up to the end of the stream.
    fn renumber(&self, input: &mut Input<'_>, by: u32, splices: &mut Vec<Splice>) -> Result<()> {
        let size = input.size();
        let mut offset = self.place.end;
        while let Some(found) = page::find(input, offset..size)? {
            offset = found.end();
            if found.serial != self.serial {
                continue;
            }
            // Another link of a chain may have the same number of its stream.
            if found.is_first() {
                break;
            }
            if splices.len() == MAX_PAGES {
                return Err(Error::limit(
                    "the number of pages of an Ogg stream that has to change",
                    MAX_PAGES,
                ));
            }
            splices.push(renumbered(input, &found, by)?);
            input.control().report(offset, size);
        }
        Ok(())
    }
}

fn flac_block(kind: u8, body: &Parts) -> Parts {
    let [_, sizes @ ..] = (body.len() as u32).to_be_bytes();
    let mut block = Parts::default();
    block.push(&[kind]);
    block.push(&sizes);
    block.append(body);
    block
}

/// The number and the checksum of a page, which follow each other.
fn renumbered(input: &mut Input<'_>, found: &Page, by: u32) -> Result<Splice> {
    let mut page = input.exactly(found.offset, found.bytes(), "a page")?.to_vec();
    let place = SEQUENCE.start..page::CHECKSUM.end;
    if let Some(field) = page.get_mut(SEQUENCE) {
        field.copy_from_slice(&found.sequence.wrapping_add(by).to_le_bytes());
    }
    set_checksum(&mut page);
    let field = page.get(place.clone()).and_then(|field| field.first_chunk());
    Ok(Splice {
        place: found.offset + place.start as u64..found.offset + place.end as u64,
        data: Data::Field(field.copied().unwrap_or_default()),
    })
}
