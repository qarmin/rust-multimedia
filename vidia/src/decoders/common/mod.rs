//! What the decoders share: the types that containers and decoders exchange, errors, limits, and the readers and transforms that several codecs need.

#![allow(
    clippy::allow_attributes,
    clippy::new_without_default,
    reason = "the parts were internal modules of one crate and keep their form"
)]

pub mod accelerated;
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(crate) mod arithmetic_writer;
pub mod bit_reader;
pub(crate) mod bit_writer;
pub mod blocks;
pub mod bool_decoder;
#[cfg(any(feature = "encoding", feature = "vp8", feature = "vp9"))]
pub mod bool_encoder;
pub mod bytes;
pub mod checksum;
mod colors;
#[cfg(all(test, feature = "containers", any(feature = "vp8", feature = "vp9")))]
pub mod damaging;
mod decoder;
#[cfg(any(feature = "vp8", feature = "vp9"))]
pub mod desync;
pub mod dv;
pub mod error;
pub mod float_transform;
pub mod guessing;
mod hdr;
pub mod interrupt;
pub mod limits;
pub mod links;
pub mod media;
pub mod nal;
pub mod names;
mod orientation;
pub mod parallel;
pub mod reader;
mod resize;
pub mod rgb;
pub mod roughness;
mod scale;
mod scanning;
pub mod searches;
pub mod simd;
pub mod stream_units;
#[cfg(any(feature = "vp8", feature = "vp9"))]
pub mod tally;
pub mod windows_media;
#[cfg(any(feature = "vp8", feature = "vp9"))]
pub mod wrong_bit;

pub use colors::ColorChange;
#[cfg(any(feature = "h264", feature = "hevc"))]
pub(crate) use decoder::unknown_sample;
pub use decoder::{References, Shade, StandIn, VideoDecoder};
pub use resize::Scaler;
pub(crate) use simd::with_avx2;
