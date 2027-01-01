//! What the encoders and muxers share.

#![allow(
    clippy::indexing_slicing,
    clippy::many_single_char_names,
    clippy::allow_attributes,
    clippy::error_impl_error,
    reason = "pictures are indexed by positions computed from their checked size, and the one error type is the contract of every crate"
)]

pub mod blocks;
mod buffer;
mod config;
pub mod crew;
mod cuts;
mod frame;
mod group;
mod group_encoder;
mod group_rate;
mod habit;
mod info;
pub mod kernels;
mod look;
mod pace;
mod rate;
mod rate_target;
pub mod share;
pub mod side_by_side;
pub mod steady;

pub use buffer::{BufferLevel, DecoderBuffer};
pub use config::{
    Codec, Container, EncodedPacket, EncoderConfig, Error, FrameDuration, NoSpeed, Result, Speed, VideoEncoder,
    VideoStream, check_frame, check_sampled_frame,
};
pub use cuts::{Change, Cuts};
#[cfg(test)]
pub use frame::BT709;
pub use frame::{BT601, Frame, Sampling, allowed_in_mpeg};
pub use group::{Coding, LONGEST_GROUP, Layer};
pub use group_encoder::{CodedPicture, GroupEncoder, PictureCoder};
pub use habit::Habit;
pub use info::EncoderInfo;
pub use look::Look;
pub use pace::{Pace, SHORT_GROUP, USUAL_GROUP};
pub use rate::{MAX_QP, RateControl, code_near_share};
pub use rate_target::{Budget, NoQuality, Quality, Rate};

pub use crate::decoders::common::bool_encoder::BoolEncoder;
