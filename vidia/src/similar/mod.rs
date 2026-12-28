//! Finding videos with the same content whatever their size, codec, bit rate, frame rate or black bars.
//!
//! A [`Signature`] is made once for each file and can be stored (feature `serde`); [`find_similar`] then groups any
//! number of them without touching the files. The method follows `similario_core`: a few time windows are reduced to
//! small grey cubes, whose low frequencies give the bits to compare.

#![expect(
    clippy::indexing_slicing,
    reason = "indices come from the length of the same slice or are bounded by constants"
)]

mod compare;
mod group;
mod hash;
mod picture;
mod signature;

pub use compare::{ClipOptions, CompareOptions, Match, Relation, compare};
pub use group::{Group, Member, find_similar};
pub use signature::{Signature, SignatureOptions};
