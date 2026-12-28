//! MPEG program streams, as on DVDs and in `.mpg` files, of MPEG-1 and MPEG-2: packs with packets of several streams. The streams of sound are put together again, the first known one in front, and each of them is read like a bare file of its codec.

#[cfg(feature = "repair")]
mod chosen;
mod estimate;
#[cfg(feature = "repair")]
mod filling;
mod headers;
mod music;
#[cfg(feature = "repair")]
mod pcm_filling;
mod pcm_gaps;
#[cfg(feature = "repair")]
mod writer;

use alloc::{boxed::Box, format, sync::Arc, vec::Vec};
use core::ops::Range;

#[cfg(feature = "repair")]
pub(crate) use self::{
    chosen::{Chosen, PcmStream, Repairable},
    filling::Edit,
    writer::{PsFile, PsWriter},
};
use self::{
    estimate::{Part, estimate},
    headers::{Header, Id, Kind, SHORTEST_BITS, find_chain, has_description, pack_bytes, sound_in, told_bytes},
    music::Guess,
};
#[cfg(feature = "std")]
use super::several::open_streams;
use super::{
    ContainerFormat, Demuxer,
    blocks::{BlockFile, BlockFormat},
    described::Described,
    dvd_pcm::DvdPcmDemuxer,
    pieces::{self, Kind as Codec, Piece, Pieces, Stream},
};
use crate::{
    control::{LongList, Stage},
    error::{Error, Result},
    input::{Input, ToldTime},
    media::{Codec as AnyCodec, Endian, PcmEncoding, PcmLayout},
    problem::{Problem, Problems},
    samples::Channels,
};

/// In front of the code of every pack and packet.
const PREFIX: [u8; 3] = [0, 0, 1];
const PREFIX_BYTES: usize = PREFIX.len() + 1;
/// MLP on discs of music, PCM on those with films.
const MLP: Id = Id {
    code: PRIVATE,
    private: Some(music::MLP),
};
/// Lower codes belong to coded pictures.
const LEAST_CODE: u8 = END;
const END: u8 = 0xb9;
const PACK: u8 = 0xba;
/// Describes all streams.
const SYSTEM: u8 = 0xbb;
/// Sound of DVDs, whose first byte tells the kind.
const PRIVATE: u8 = 0xbd;
const FIRST_SOUND: u8 = 0xc0;
const LAST_SOUND: u8 = 0xdf;
const FIRST_PICTURES: u8 = 0xe0;
const LAST_PICTURES: u8 = 0xef;
/// The code and the length of a packet.
const PACKET_START_BYTES: usize = PREFIX_BYTES + 2;
/// Enough for the longest header of a packet and what private sound has in front.
const LOOK_BYTES: usize = 300;
const SEARCH_BYTES: usize = 1 << 16;
/// Programs that copy damaged discs write zeros instead of the sectors that cannot be read, which looks like filler.
const UNREAD_BYTES: u64 = 2048;

pub(super) fn is_start(start: &[u8]) -> bool {
    pack_bytes(start).is_some()
}

/// Whether there are packs in the middle of it, so that frames in front of them and between them are no bare ones.
pub(super) fn has_packs(data: &[u8]) -> bool {
    find_chain(data).is_some()
}

/// The first whole pack of a file that begins in the middle of one.
pub(super) fn find_lost_start(input: &mut Input<'_>, start: u64) -> Result<Option<u64>> {
    let data = input.up_to(start, SEARCH_BYTES)?;
    let place = find_chain(data);
    // A whole file, or one of its scenes, that stands behind something else.
    let is_lost = |&place: &usize| !data.get(place..).is_some_and(has_description);
    Ok(place.filter(is_lost).map(|place| start + place as u64))
}

/// A place in a stream where bytes may be missing.
#[derive(Clone, Copy)]
struct Loss {
    in_stream: u64,
    in_file: u64,
    /// Otherwise only the times of the packets can tell it.
    is_sure: bool,
}

#[derive(Default)]
struct Found {
    sound: Option<(Id, Kind)>,
    /// The other known streams, whose damage is told here.
    others: Vec<Self>,
    pieces: Pieces,
    size: u64,
    units: LongList<ToldTime>,
    /// Places in the stream where bytes may be missing.
    losses: LongList<Loss>,
    /// Bytes are missing since the last packet of the sound with a time.
    has_loss: bool,
    has_end: bool,
    /// Pictures, or sound of an unknown kind.
    #[cfg(feature = "repair")]
    other_bytes: u64,
    /// Parts of the file that are no packets, or incomplete ones.
    #[cfg(feature = "repair")]
    foreign: LongList<Range<u64>>,
    problems: Problems,
}

impl Found {
    fn report(&mut self, error: &Error) {
        self.lose_all(error.offset().unwrap_or(0), true);
        self.problems.push(Problem::of_container(error));
    }

    #[cfg_attr(
        not(feature = "repair"),
        expect(
            unused_variables,
            clippy::needless_pass_by_ref_mut,
            clippy::unused_self,
            reason = "only a repair leaves them out"
        )
    )]
    fn leave_out(&mut self, part: Range<u64>) {
        #[cfg(feature = "repair")]
        self.foreign.push(part);
    }

    fn lose_all(&mut self, in_file: u64, is_sure: bool) {
        self.lose(in_file, is_sure);
        for other in &mut self.others {
            other.lose(in_file, is_sure);
        }
    }

    fn lose(&mut self, in_file: u64, is_sure: bool) {
        self.has_loss = true;
        let in_stream = self.size;
        match self.losses.last_mut().filter(|last| last.in_stream == in_stream) {
            Some(last) => last.is_sure |= is_sure,
            None if in_stream > 0 => self.losses.push(Loss {
                in_stream,
                in_file,
                is_sure,
            }),
            None => {}
        }
    }

    /// Forgets what was taken for a part of the last packet and lies behind a place in the file.
    fn cut_at(&mut self, place: u64) {
        while self.pieces.last().is_some_and(|piece| piece.in_file >= place) {
            self.size = self.pieces.pop().map_or(self.size, |piece| piece.in_stream);
        }
        if let Some(piece) = self.pieces.last() {
            self.size = self.size.min(piece.in_stream + (place - piece.in_file));
        }
        self.others.iter_mut().for_each(|other| other.cut_at(place));
    }

    /// `data` begins with the packet, whose length is known.
    fn add(&mut self, data: &[u8], offset: u64, bytes: usize) -> Result<()> {
        let &[_, _, _, code, ..] = data else {
            return Ok(());
        };
        if !matches!(code, PRIVATE | FIRST_SOUND..=LAST_SOUND) {
            return Ok(());
        }
        let Some(header) = Header::parse(data).filter(|header| header.bytes <= bytes) else {
            if self.sound.is_some_and(|(id, _)| id.code == code) {
                self.report(&Error::damaged("the header of a packet of sound is broken", offset));
            }
            return Ok(());
        };
        let body = data.get(header.bytes..data.len().min(bytes)).unwrap_or_default();
        let Some((id, mut kind, mut skipped)) = sound_in(code, body) else {
            return Ok(());
        };
        if id == MLP {
            let is_known = self.is_mlp();
            match music::guess(body) {
                Guess::Mlp(fields) => {
                    if !is_known {
                        self.forget(id);
                    }
                    (kind, skipped) = (Kind::Known(Codec::TrueHd), fields);
                }
                _ if is_known => (kind, skipped) = (Kind::Known(Codec::TrueHd), music::MLP_BYTES),
                // No decoder could start here.
                Guess::Unsure if self.kind_of(id).is_none() => return Ok(()),
                Guess::Unsure | Guess::Pcm => {}
            }
        }
        let known = self.kind_of(id);
        if known != Some(kind) && matches!(known, Some(Kind::Pcm { is_of_music: true, .. })) {
            if music::pcm(body).is_some() {
                return Err(Error::unsupported("PCM of DVD-Audio that changes its format"));
            }
            self.report(&Error::damaged("the header of a packet of sound is broken", offset));
            return Ok(());
        }
        if self.sound.is_none_or(|(_, known)| known.rank() < kind.rank()) {
            self.begin_with(id, kind);
        }
        if !kind.is_known() {
            #[cfg(feature = "repair")]
            {
                self.other_bytes = self.other_bytes.saturating_add(bytes as u64);
            }
            return Ok(());
        }
        let start = header.bytes + skipped;
        if self.has(id) {
            if header.is_scrambled {
                return Err(Error::unsupported("an encrypted MPEG program stream"));
            }
            self.add_sound(&header, start..bytes, offset);
        } else if let Some(other) = self.others.iter_mut().find(|other| other.has(id)) {
            other.add_sound(&header, start..bytes, offset);
        } else if cfg!(feature = "std") && !header.is_scrambled {
            // Reading several streams of one source needs a lock, which only the standard library has.
            let mut other = Self {
                sound: Some((id, kind)),
                ..Self::default()
            };
            other.add_sound(&header, start..bytes, offset);
            self.others.push(other);
        }
        Ok(())
    }

    fn kind_of(&self, id: Id) -> Option<Kind> {
        let sounds = self.others.iter().filter_map(|other| other.sound).chain(self.sound);
        sounds.into_iter().find(|&(known, _)| known == id).map(|(_, kind)| kind)
    }

    fn is_mlp(&self) -> bool {
        self.kind_of(MLP) == Some(Kind::Known(Codec::TrueHd))
    }

    /// Whether the start of a packet does not show what it has.
    fn has_to_see_all(&self, data: &[u8]) -> bool {
        let Some(header) = Header::parse(data).filter(|_| data.get(PREFIX.len()) == Some(&PRIVATE)) else {
            return false;
        };
        data.get(header.bytes..).is_some_and(music::has_mlp_fields) && !self.is_mlp()
    }

    /// Drops what was read of a stream that turns out to be another one.
    fn forget(&mut self, id: Id) {
        self.others
            .retain(|other| other.sound.is_none_or(|(known, _)| known != id));
        if self.sound.is_some_and(|(known, _)| known == id) {
            self.sound = None;
            self.pieces = Pieces::default();
            self.size = 0;
            self.units = LongList::default();
            self.losses = LongList::default();
        }
    }

    /// Leaves out the first part of a unit of MLP, whose rest is in the next file of a disc.
    #[cfg(feature = "truehd")]
    fn end_with_whole_unit(&mut self, input: &mut Input<'_>) -> Result<()> {
        use crate::codecs::truehd::{Group, start_of_cut_unit};
        if self.sound.is_none_or(|(_, kind)| kind != Kind::Known(Codec::TrueHd)) {
            return Ok(());
        }
        let first = self.size.saturating_sub(Group::MOST_BYTES as u64);
        let index = self.pieces.partition_point(|piece| piece.in_stream < first);
        let pieces = self.pieces.get(index..).unwrap_or_default();
        let ends = pieces.iter().skip(1).map(|next| next.in_stream).chain([self.size]);
        let mut data = Vec::new();
        for (piece, end) in pieces.iter().zip(ends) {
            let bytes = (end - piece.in_stream) as usize;
            data.extend_from_slice(input.exactly(piece.in_file, bytes, "a packet of the sound")?);
        }
        if let Some(place) = start_of_cut_unit(&data) {
            self.size -= (data.len() - place) as u64;
        }
        Ok(())
    }

    /// Makes another stream the first one. What was read of the old one goes to those beside it.
    fn begin_with(&mut self, id: Id, kind: Kind) {
        let old = Self {
            sound: self.sound.replace((id, kind)),
            pieces: core::mem::take(&mut self.pieces),
            size: core::mem::take(&mut self.size),
            units: core::mem::take(&mut self.units),
            losses: core::mem::take(&mut self.losses),
            ..Self::default()
        };
        if cfg!(feature = "std") && old.size > 0 {
            self.others.push(old);
        }
    }

    fn has(&self, id: Id) -> bool {
        self.sound.is_some_and(|(sound, kind)| sound == id && kind.is_known())
    }

    /// `part` is what a packet at `offset` has of the sound.
    fn add_sound(&mut self, header: &Header, part: Range<usize>, offset: u64) {
        if let Some(time) = header.time {
            self.units.push(ToldTime {
                place: self.size,
                time,
                is_behind_loss: core::mem::take(&mut self.has_loss),
                bytes_per_second: 0,
            });
        }
        if !part.is_empty() {
            self.pieces.push(Piece {
                in_stream: self.size,
                in_file: offset + part.start as u64,
            });
            self.size += part.len() as u64;
        }
    }

    /// Damage may look like a packet of a stream that does not exist.
    #[cfg(feature = "std")]
    fn least_bytes(&self) -> u64 {
        const LEAST_SHARE: u64 = 32;
        (self.size / LEAST_SHARE).max(1)
    }

    /// Whether there are pictures or other sound.
    #[cfg(feature = "repair")]
    fn has_others(&self) -> bool {
        let least = self.least_bytes();
        self.other_bytes >= least || self.others.iter().any(|other| other.size >= least)
    }

    /// The streams beside the first one.
    #[cfg(feature = "std")]
    fn take_others(&mut self) -> Vec<Self> {
        let least = self.least_bytes();
        let has_end = self.has_end || !self.problems.is_empty();
        let others = core::mem::take(&mut self.others).into_iter();
        let others = others.filter(|other| other.size >= least);
        others.map(|other| Self { has_end, ..other }).collect()
    }
}

/// The next pack or packet of a stream of sound or pictures.
fn find_next(input: &mut Input<'_>, mut offset: u64) -> Result<Option<u64>> {
    loop {
        let data = input.up_to(offset, SEARCH_BYTES)?;
        let is_last = data.len() < SEARCH_BYTES;
        let place = memchr::memmem::find_iter(data, &PREFIX).find(|&place| {
            let code = data.get(place + PREFIX.len());
            code.is_some_and(|&code| matches!(code, PACK | PRIVATE | FIRST_SOUND..=LAST_PICTURES))
        });
        if let Some(place) = place {
            return Ok(Some(offset + place as u64));
        }
        if is_last {
            return Ok(None);
        }
        offset += (data.len() - PREFIX.len()) as u64;
    }
}

/// When bytes are missing in a packet, its length leads into a later pack. This finds the first one that begins inside of it.
fn find_inside(input: &mut Input<'_>, packet: Range<u64>) -> Result<Option<u64>> {
    let from = packet.start + PREFIX.len() as u64;
    let data = input.up_to(from, (packet.end - from) as usize + LOOK_BYTES)?;
    let place = find_chain(data).map(|place| from + place as u64);
    Ok(place.filter(|&place| place < packet.end))
}

/// Reads the whole file.
fn read(input: &mut Input<'_>, start: u64) -> Result<Found> {
    let size = input.size();
    let mut found = walk(input, Found::default(), start..size)?;
    found.fill_pcm(&input.control().cancel)?;
    #[cfg(feature = "truehd")]
    if !found.has_end && found.problems.is_empty() {
        found.end_with_whole_unit(input)?;
        for other in &mut found.others {
            other.end_with_whole_unit(input)?;
        }
    }
    Ok(found)
}

/// Walks over all packs and packets that begin in a part of the file, also behind damage.
fn walk(input: &mut Input<'_>, mut found: Found, part: Range<u64>) -> Result<Found> {
    let size = input.size();
    let mut offset = part.start;
    // Pictures may leave the length of their packets open.
    let mut is_open = false;
    let mut last_packet = None;
    let mut filler_bytes = 0;
    while offset < part.end {
        input.control().report_in(Stage::Opening, offset, size);
        let data = input.up_to(offset, LOOK_BYTES)?;
        let zeros = data.iter().take_while(|&&byte| byte == 0).count();
        if zeros == data.len() || zeros >= PREFIX.len() {
            // Filler between packets and behind the last one.
            let is_last = zeros == data.len() && offset + zeros as u64 >= size;
            let filler = if is_last { zeros } else { zeros + 1 - PREFIX.len() };
            filler_bytes += filler as u64;
            if filler_bytes >= UNREAD_BYTES {
                found.lose_all(offset, false);
            }
            offset += filler as u64;
            continue;
        }
        filler_bytes = 0;
        let code = match *data {
            [0, 0, 1, code, ..] if code >= LEAST_CODE => Some(code),
            _ => None,
        };
        let bytes = match code {
            Some(END) => {
                found.has_end = true;
                offset += PREFIX_BYTES as u64;
                continue;
            }
            Some(_) => told_bytes(data),
            None => None,
        };
        let is_cut = |bytes: usize| offset + bytes as u64 > size;
        match bytes {
            Some(bytes) if is_cut(bytes) => {
                let is_end = find_next(input, offset + 1)?.is_none();
                if is_end {
                    let there = (size - offset) as usize;
                    found.add(input.up_to(offset, LOOK_BYTES)?, offset, there)?;
                    found.report(&Error::truncated("the file ends in a packet", size));
                    found.leave_out(offset..size);
                    break;
                }
            }
            Some(PACKET_START_BYTES) if matches!(code, Some(FIRST_PICTURES..=LAST_PICTURES)) => {
                is_open = true;
                #[cfg(feature = "repair")]
                {
                    // Their length is not known, but only pictures have such packets.
                    found.other_bytes = u64::MAX;
                }
                offset += PACKET_START_BYTES as u64;
                continue;
            }
            Some(bytes) => {
                is_open = false;
                #[cfg(feature = "repair")]
                if matches!(code, Some(FIRST_PICTURES..=LAST_PICTURES)) {
                    found.other_bytes = found.other_bytes.saturating_add(bytes as u64);
                }
                if found.has_to_see_all(data) {
                    found.add(input.up_to(offset, bytes)?, offset, bytes)?;
                } else {
                    found.add(data, offset, bytes)?;
                }
                last_packet = Some(offset..offset + bytes as u64);
                offset += bytes as u64;
                continue;
            }
            None if code.is_some() && data.len() < LOOK_BYTES && find_next(input, offset + 1)?.is_none() => {
                found.report(&Error::truncated("the file ends in the header of a packet", size));
                found.leave_out(offset..size);
                break;
            }
            None => {}
        }
        if !core::mem::take(&mut is_open) {
            let last = last_packet.take().filter(|last| last.end == offset);
            if let Some(last) = last
                && let Some(place) = find_inside(input, last.clone())?
            {
                found.leave_out(last.start..place);
                found.cut_at(place);
                found.report(&Error::damaged("bytes of a packet are missing", place));
                offset = place;
                continue;
            }
            found.report(&Error::damaged("no packet where one should be", offset));
            let next = find_next(input, offset + 1)?;
            found.leave_out(offset..next.unwrap_or(size));
            let Some(next) = next else {
                break;
            };
            offset = next;
            continue;
        }
        let Some(next) = find_next(input, offset + 1)? else {
            break;
        };
        offset = next;
    }
    Ok(found)
}

/// `problem` is what is wrong in front of `start`.
pub(super) fn open<'a>(mut input: Input<'a>, start: u64, problem: Option<Problem>) -> Result<Box<dyn Demuxer + 'a>> {
    if let Some(mut estimate) = estimate(&mut input, start)? {
        if let Some(problem) = problem {
            estimate.first.found.problems.push(problem);
        }
        input.note_estimate();
        #[cfg(feature = "std")]
        return open_streams(input, estimate.first, estimate.others, open_part);
        #[cfg(not(feature = "std"))]
        return open_part(input, estimate.first);
    }
    let mut found = read(&mut input, start)?;
    if let Some(problem) = problem {
        found.problems.push(problem);
    }
    open_all(input, found)
}

/// Also tells where the first stream lies in the file.
#[cfg(feature = "repair")]
pub(super) fn open_with_media(mut input: Input<'_>, start: u64) -> Result<(Box<dyn Demuxer + '_>, Vec<Range<u64>>)> {
    let found = read(&mut input, start)?;
    let ends = found.pieces.iter().skip(1).map(|next| next.in_stream);
    let places = found.pieces.iter().zip(ends.chain([found.size]));
    let media = places
        .filter(|(piece, _)| !piece.is_silence())
        .map(|(piece, end)| piece.in_file..piece.in_file + (end - piece.in_stream));
    let media = media.collect();
    Ok((open_all(input, found)?, media))
}

#[cfg_attr(
    not(feature = "std"),
    expect(unused_mut, reason = "only the standard library has a lock for several streams")
)]
fn open_all(input: Input<'_>, mut found: Found) -> Result<Box<dyn Demuxer + '_>> {
    #[cfg(feature = "std")]
    {
        let others = found.take_others();
        open_streams(input, found, others, open_found)
    }
    #[cfg(not(feature = "std"))]
    open_found(input, found)
}

/// What was read of a long file.
fn open_part(input: Input<'_>, part: Part) -> Result<Box<dyn Demuxer + '_>> {
    Ok(Described::whole(
        open_found(input, part.found)?,
        part.seconds,
        part.bytes,
    ))
}

fn open_found(input: Input<'_>, found: Found) -> Result<Box<dyn Demuxer + '_>> {
    let Some((_, kind)) = found.sound else {
        return Err(Error::unsupported("an MPEG program stream without known sound"));
    };
    // Large films are cut into files wherever a pack ends, so the last frame of one may go on in the next.
    let is_open = !found.has_end && found.problems.is_empty();
    let stream = Stream::new(input, Arc::new(found.pieces), found.size, Arc::new(found.units));
    let stream = stream.ending_anywhere(is_open);
    let codec = match kind {
        Kind::Known(codec) => codec,
        Kind::Pcm {
            bits,
            sample_rate,
            channels,
            ..
        } if bits > SHORTEST_BITS => {
            let channels = Channels::new(channels.into());
            return Ok(pieces::open_with(
                stream,
                ContainerFormat::MpegPs,
                found.problems,
                |input| Box::new(DvdPcmDemuxer::new(input, bits, sample_rate, channels)),
            ));
        }
        Kind::Pcm {
            sample_rate, channels, ..
        } => {
            let file = file_of_pcm(sample_rate, channels, found.size);
            return Ok(pieces::open_blocks(stream, file, found.problems));
        }
        Kind::Other(name) => {
            return Err(Error::unsupported(format!("{name} in an MPEG program stream")));
        }
    };
    pieces::open(stream, (ContainerFormat::MpegPs, codec), found.problems)
}

fn file_of_pcm(sample_rate: u32, channels: u8, bytes: u64) -> BlockFile {
    const SAMPLE_BYTES: u8 = SHORTEST_BITS / 8;
    BlockFile {
        container: ContainerFormat::MpegPs,
        format: BlockFormat {
            codec: AnyCodec::Pcm(PcmLayout {
                encoding: PcmEncoding::Signed,
                endian: Endian::Big,
                bytes: SAMPLE_BYTES,
                bits: SHORTEST_BITS,
            }),
            sample_rate,
            channels: Channels::new(channels.into()),
            block_bytes: u32::from(SAMPLE_BYTES) * u32::from(channels),
            codec_config: Vec::new(),
        },
        start: 0,
        bytes,
        missing_bytes: 0,
        endian: Endian::Big,
        alignment: 1,
        sizes: Vec::new(),
        told_samples: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::Control;

    fn walked(data: &[u8]) -> Found {
        walk(
            &mut Input::new(Box::new(data), Control::default()),
            Found::default(),
            0..data.len() as u64,
        )
        .unwrap()
    }

    fn sound(bytes: &[u8]) -> Vec<u8> {
        let len = (bytes.len() as u16 + 1).to_be_bytes();
        [&[0, 0, 1, 0xc0][..], &len, &[0x0f], bytes].concat()
    }

    #[test]
    fn packets_are_found_behind_filler_pictures_and_damage() {
        let pack: Vec<_> = b"\0\0\x01\xba\x21\0\x01\0\x01\x80\0\x01".to_vec();
        let start = [&pack[..], &sound(b"abc")].concat();
        let whole = [&start[..], &[0; 1000], &sound(b"def"), &[0, 0, 1, END], &[0; 10]].concat();
        let found = walked(&whole);
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        assert!(found.has_end);
        assert_eq!((found.size, found.pieces.len()), (6, 2));
        assert_eq!(found.pieces[1].in_file, (start.len() + 1000 + 7) as u64);

        let pictures = [&start[..], b"\0\0\x01\xe0\0\0picture\0\0\x01\x05more", &sound(b"def")].concat();
        let found = walked(&pictures);
        assert!(found.problems.is_empty(), "{:?}", found.problems);
        assert_eq!(found.size, 6);

        let damaged = [&start[..], b"something else", &sound(b"def")].concat();
        let found = walked(&damaged);
        assert_eq!((found.problems.count(), found.size), (1, 6));

        let cut = &whole[..start.len() + 1000 + 8];
        let found = walked(cut);
        assert_eq!((found.problems.count(), found.size), (1, 4));
    }

    #[test]
    fn sound_that_can_be_decoded_goes_first() {
        let private = |body: &[u8]| {
            let mut packet = sound(body);
            packet[3] = PRIVATE;
            packet
        };
        let (dts, ac3) = (private(b"\x88\x01\0\x01abcd"), private(b"\x80\x01\0\x01ef"));
        let mut found = walked(&[dts.clone(), ac3, dts].concat());
        assert_eq!(
            (found.sound.map(|(_, kind)| kind), found.size),
            (Some(Kind::Known(Codec::Ac3)), 2)
        );
        let others = found.take_others();
        assert_eq!(others.len(), 1);
        assert_eq!((others[0].size, others[0].pieces.len()), (8, 2));
    }

    #[test]
    fn streams_are_told_apart() {
        let mut other = sound(b"other");
        other[3] = 0xc1;
        let mut found = walked(&[sound(b"abc"), other.clone(), sound(b"def"), other].concat());
        assert_eq!((found.size, found.pieces.len()), (6, 2));
        let others = found.take_others();
        assert_eq!(others.len(), 1);
        assert_eq!((others[0].size, others[0].pieces.len()), (10, 2));
    }
}
