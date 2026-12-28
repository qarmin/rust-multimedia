//! What the tests of the decoders share: the comparison with ffmpeg, which the tests of the whole library use as well, and the parts that need the inside of the decoders.

#![allow(
    clippy::allow_attributes,
    clippy::indexing_slicing,
    clippy::unwrap_used,
    reason = "a panic is how a test fails"
)]

mod links;
mod planner;
#[path = "../../../tests/all/support/mod.rs"]
mod support;

pub(crate) use links::{Maker, check_needs};
pub(crate) use planner::{Planning, check_planner};
pub(crate) use support::*;
