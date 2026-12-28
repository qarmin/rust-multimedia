//! What a repair needs to know of bursts.

use alloc::{sync::Arc, vec::Vec};
use core::{cmp::Ordering, ops::Range};

use super::{Bursts, HEADER_BYTES, Packed, Start, own_bytes, swap};
use crate::{
    containers::{
        blocks::BlockFile,
        pieces::{Kind, Piece, Pieces, Stream, place_in_file},
        resize::{sizes_for, told_end},
    },
    error::Result,
    input::Input,
};

/// How a file has to change so that all its bursts begin at a regular distance.
pub(crate) struct Regular {
    pieces: Arc<Pieces>,
    size: u64,
    /// Right sizes for the headers and their places.
    pub(crate) sizes: Vec<(u64, Vec<u8>)>,
    /// Places in the new file where zeros were put in.
    pub(crate) filled: Vec<u64>,
    /// Those where something was taken out.
    pub(crate) shortened: Vec<u64>,
}

impl Regular {
    /// Reads like the new file, but with the old sizes.
    pub(crate) fn view<'a>(&self, input: Input<'a>) -> Input<'a> {
        let stream = Stream::new(
            input,
            Arc::clone(&self.pieces),
            self.size,
            #[cfg(feature = "mpegts")]
            Arc::default(),
        );
        stream.into_input()
    }

    /// Turns places in the new file into those of the old one.
    pub(crate) fn old_place(&self, place: u64) -> u64 {
        place_in_file(&self.pieces, place)
    }
}

impl Packed {
    /// Right first bytes for bursts that have lost theirs, as they stand in the file. The start of a frame of AC-3 is put right as well, so that a repair knows its length.
    pub(crate) fn lost_starts(&self, input: &mut Input<'_>, bursts: &Bursts) -> Result<Vec<(u64, Vec<u8>)>> {
        let starts = || bursts.places.iter().map(|piece| piece.in_file - HEADER_BYTES as u64);
        let mut good = None;
        for place in starts() {
            let start = Start::read(input, place)?;
            if self.form.kind != Kind::Ac3 || is_like(&start, &start) {
                good = Some(start);
                break;
            }
        }
        let Some(good) = good else {
            return Ok(Vec::new());
        };
        let is_whole = |start: &Start| self.form.kind != Kind::Ac3 || is_like(start, &good);
        let mut lost = Vec::new();
        for &place in bursts.lost.iter() {
            let mut start = Start::read(input, place)?;
            if is_whole(&start) {
                let own = own_bytes(self.form.kind, start.frame());
                start.0[..HEADER_BYTES].copy_from_slice(&good.0[..HEADER_BYTES]);
                if let Some(own) = own {
                    start.set_length(self.form.length_of(own));
                }
                lost.push((place, start.in_file()));
            } else {
                lost.push((place, good.in_file()));
            }
        }
        for place in starts() {
            if !is_whole(&Start::read(input, place)?) {
                lost.push((place, good.in_file()));
            }
        }
        Ok(lost)
    }

    /// Fills up bursts that lost bytes and shortens those that got some more. `None` when all have their length.
    pub(crate) fn regular(
        &self,
        input: &mut Input<'_>,
        mut file: BlockFile,
        bursts: &Bursts,
    ) -> Result<Option<Regular>> {
        let mut pieces = Pieces::default();
        pieces.push(Piece {
            in_stream: 0,
            in_file: 0,
        });
        let (mut filled, mut shortened) = (Vec::new(), Vec::new());
        // The next place of the old file is this far behind its end in the new one.
        let mut added = 0_i64;
        let mut all_filled = 0;
        for burst in bursts.irregular.iter() {
            let bytes = burst.end - burst.start;
            let wanted = self.slots_in(bytes) * self.form.distance;
            let end = burst.end.saturating_add_signed(added);
            added += wanted.cast_signed() - bytes.cast_signed();
            let next = burst.end.saturating_add_signed(added);
            match wanted.cmp(&bytes) {
                Ordering::Equal => continue,
                Ordering::Less => shortened.push(next),
                Ordering::Greater => {
                    pieces.push(Piece::silence(end, burst.end));
                    all_filled += wanted - bytes;
                    filled.push(end);
                }
            }
            pieces.push(Piece {
                in_stream: next,
                in_file: burst.end,
            });
        }
        // Such a file consists of headers and has no sound.
        let has_sound = all_filled <= file.bytes;
        if filled.len() + shortened.len() == 0 || !has_sound {
            return Ok(None);
        }
        let size = input.size().saturating_add_signed(added);
        // Mostly the headers still tell the sizes from before the loss.
        let sizes = if told_end(input, &file)? == Some(size) {
            Vec::new()
        } else {
            file.bytes = file.bytes.saturating_add_signed(added);
            sizes_for(&file, size)
        };
        Ok(Some(Regular {
            pieces: Arc::new(pieces),
            size,
            sizes,
            filled,
            shortened,
        }))
    }

    /// Where the sound of the bursts lies in the file.
    pub(in crate::containers::wav) fn media(bursts: &Bursts) -> Vec<Range<u64>> {
        let ends = bursts
            .places
            .iter()
            .skip(1)
            .map(|next| next.in_stream)
            .chain([bursts.size]);
        let places = bursts.places.iter().zip(ends);
        places
            .map(|(piece, end)| piece.in_file..piece.in_file + (end - piece.in_stream))
            .collect()
    }
}

impl Start {
    fn set_length(&mut self, length: u16) {
        self.0[HEADER_BYTES - 2..HEADER_BYTES].copy_from_slice(&length.to_be_bytes());
    }

    fn in_file(&self) -> Vec<u8> {
        let mut start = self.0;
        swap(&mut start);
        start.to_vec()
    }
}

/// Whether a burst holds a frame of AC-3 with the format of another one.
#[cfg(feature = "ac3")]
fn is_like(start: &Start, good: &Start) -> bool {
    use crate::codecs::ac3::header::FrameHeader;
    let headers = FrameHeader::parse(start.frame()).zip(FrameHeader::parse(good.frame()));
    headers.is_some_and(|(header, good)| header.has_same_format(&good))
}

#[cfg(not(feature = "ac3"))]
const fn is_like(_start: &Start, _good: &Start) -> bool {
    true
}
