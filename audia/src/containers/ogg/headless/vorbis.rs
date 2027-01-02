//! New headers of Vorbis. Its tables cannot be guessed, but they often survive the first page or are the same in another file of the same program.

use alloc::vec::Vec;

use super::Found;
use crate::codecs::vorbis::{
    Modes, are_read_to_the_end,
    headers::{Identification, is_comment, is_tables},
};

/// Exponents of the lengths of short and long blocks that encoders use, the most common ones first, with the rate that they are mostly used for.
const USUAL_BLOCKS: [([u32; 2], u32); 5] = [
    ([8, 11], 44_100),
    ([9, 10], 22_050),
    ([8, 9], 8000),
    ([9, 9], 8000),
    ([10, 10], 16_000),
];
const USUAL_RATE: u32 = 44_100;
const NO_COMMENTS: &[u8] = b"\x03vorbis\0\0\0\0\0\0\0\0\x01";

pub(super) struct NewHeaders {
    /// Those that have to be put in front, the others stand in the file.
    pub(super) packets: Vec<Vec<u8>>,
    /// Page of the file with which it goes on.
    pub(super) place: u64,
    pub(super) is_guessed: bool,
}

/// `None` when this is no Vorbis or nothing has its tables. `remains` is what stands in front of the first whole page, `references` are the headers of other files.
pub(super) fn headers(packets: &[Found], remains: &[u8], references: &[[&[u8]; 3]]) -> Option<NewHeaders> {
    let Some(tables) = packets.iter().position(|packet| is_tables(&packet.data)) else {
        let place = packets.first()?.page;
        let is_right = |[first, _, tables]: &&[&[u8]; 3]| {
            fits(first, tables, packets, None) && are_read_to_the_end(first, tables, data_of(packets))
        };
        let [first, _, tables] = references.iter().find(is_right)?;
        return Some(NewHeaders {
            packets: [first, NO_COMMENTS, tables].map(<[u8]>::to_vec).to_vec(),
            place,
            is_guessed: false,
        });
    };
    let (in_front, rest) = packets.split_at(tables);
    let (tables, sound) = rest.split_first()?;
    let start = tables.position;
    let is_right = |first: &[u8]| fits(first, &tables.data, sound, start);
    let of_references = references.iter().filter(|[first, _, other]| {
        // those for another number of channels may be the same
        *other == tables.data && are_read_to_the_end(first, other, data_of(sound))
    });
    let mut known = remains_of_first(remains)
        .into_iter()
        .chain(of_references.map(|[first, ..]| first.to_vec()));
    let known = known.find(|first| is_right(first));
    let is_guessed = known.is_none();
    let first = known.or_else(|| guessed(&tables.data, sound, start))?;
    let comment = in_front.iter().find(|packet| is_comment(&packet.data));
    let missing = comment.is_none().then(|| NO_COMMENTS.to_vec());
    Some(NewHeaders {
        packets: [first].into_iter().chain(missing).collect(),
        place: comment.unwrap_or(tables).page,
        is_guessed,
    })
}

fn data_of(packets: &[Found]) -> impl Iterator<Item = &[u8]> {
    packets.iter().map(|packet| packet.data.as_slice())
}

/// The first packet, which ends in front of the second page, when only the header of its page is damaged.
fn remains_of_first(remains: &[u8]) -> Option<Vec<u8>> {
    const MAGIC: &[u8] = b"\x01vorbis";
    let packet = remains.last_chunk::<{ Identification::BYTES }>()?;
    let mut packet = packet.to_vec();
    packet.get_mut(..MAGIC.len())?.copy_from_slice(MAGIC);
    Identification::parse(&packet).ok()?;
    Some(packet)
}

/// Whether the blocks are as long as the positions of the pages tell.
fn fits(first: &[u8], tables: &[u8], sound: &[Found], start: Option<i64>) -> bool {
    let Ok(first) = Identification::parse(first) else {
        return false;
    };
    let modes = Modes::of_tables(tables, first.channels);
    let counts = modes.and_then(|modes| Counts::of(sound, &modes, start));
    counts.is_some_and(|counts| counts.fit(first.blocks))
}

fn guessed(tables: &[u8], sound: &[Found], start: Option<i64>) -> Option<Vec<u8>> {
    /// Those whose loudspeakers have a known place.
    const MOST_CHANNELS: u8 = 8;
    let likely = (1..=MOST_CHANNELS).filter_map(|channels| guessed_with(channels, tables, sound, start));
    let likely: Vec<_> = likely.collect();
    let is_right = |first: &&Vec<u8>| are_read_to_the_end(first, tables, data_of(sound));
    likely.iter().find(is_right).or_else(|| likely.first()).cloned()
}

fn guessed_with(channels: u8, tables: &[u8], sound: &[Found], start: Option<i64>) -> Option<Vec<u8>> {
    let modes = Modes::of_tables(tables, channels)?;
    let counts = Counts::of(sound, &modes, start)?;
    let usual = USUAL_BLOCKS.iter().map(|(bits, _)| *bits);
    let all = Identification::BLOCK_BITS;
    let all = all.flat_map(|long| (*Identification::BLOCK_BITS.start()..=long).map(move |short| [short, long]));
    // without modes for long blocks encoders write the same length twice
    let mut bits = usual
        .chain(all)
        .filter(|[short, long]| modes.have_long() || short == long);
    let bits = bits.find(|bits| counts.fit(bits.map(|bits| 1 << bits)))?;
    let rate = USUAL_BLOCKS.iter().find(|(usual, _)| *usual == bits);
    let rate = rate.map_or(USUAL_RATE, |(_, rate)| *rate);
    Some(Identification::write(channels, rate, bits))
}

/// Quarters of blocks between two positions, and how many samples these are apart.
struct Counts(Vec<Between>);

struct Between {
    quarters: [i64; 2],
    samples: i64,
    /// The end of the last page may not be played.
    is_end: bool,
}

impl Counts {
    /// `None` when a packet is none of Vorbis. `start` is the position in front of all packets.
    fn of(sound: &[Found], modes: &Modes, start: Option<i64>) -> Option<Self> {
        let mut found = Vec::new();
        let mut last = start;
        let mut before: Option<usize> = None;
        let mut quarters = [0; 2];
        for packet in sound {
            let kind = usize::from(modes.is_long(&packet.data)?);
            if let Some(before) = before.replace(kind) {
                for kind in [before, kind] {
                    *quarters.get_mut(kind)? += 1;
                }
            }
            let Some(position) = packet.position else {
                continue;
            };
            let quarters = core::mem::take(&mut quarters);
            if let Some(last) = last.replace(position) {
                found.push(Between {
                    quarters,
                    samples: position.checked_sub(last)?,
                    is_end: packet.is_last,
                });
            }
        }
        Some(Self(found))
    }

    fn fit(&self, blocks: [u16; 2]) -> bool {
        const QUARTERS: i64 = 4;
        self.0.iter().all(|between| {
            let samples = between.quarters.iter().zip(blocks);
            let samples = samples.map(|(count, block)| count * i64::from(block)).sum::<i64>() / QUARTERS;
            let unplayed = samples - between.samples;
            unplayed == 0 || between.is_end && (0..i64::from(blocks[1])).contains(&unplayed)
        })
    }
}
