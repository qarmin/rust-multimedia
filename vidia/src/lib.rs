//! Pure-Rust video demuxing, decoding, integrity checking, repair and similarity search.
//!
//! Every container and codec sits behind its own cargo feature; see `README.md` for the list.

#![cfg_attr(
    all(feature = "rewrite", not(all(feature = "containers", feature = "codecs"))),
    allow(
        dead_code,
        unused_imports,
        unused_variables,
        clippy::allow_attributes,
        reason = "what all writers share is more than those of a few containers need"
    )
)]

extern crate alloc;
/// The files of `tests/all/support/` are compiled into the tests of the library as well.
#[cfg(test)]
extern crate self as vidia;

/// The examples of the guide, which are compiled with the documentation.
#[cfg(all(doctest, feature = "check", feature = "edit", feature = "mmap"))]
#[doc = include_str!("../docs/BEST_PRACTICES.md")]
mod best_practices {}

#[cfg(feature = "transcode")]
pub mod captions;
#[cfg(feature = "check")]
pub mod check;
pub mod codecs;
pub mod containers;
mod control;
mod decoders;
#[cfg(feature = "edit")]
pub mod edit;
#[cfg(any(
    feature = "encode-mjpeg",
    feature = "encode-h264",
    feature = "encode-vp8",
    feature = "encode-hevc",
    feature = "encode-av1",
    feature = "encode-mpeg4",
    feature = "encode-mpeg2",
    feature = "encode-ffv1",
    feature = "encode-vp9",
    feature = "mux-mp4",
    feature = "mux-avi",
    feature = "mux-mkv",
    feature = "mux-ivf",
    feature = "transcode"
))]
pub mod encode;
#[cfg(feature = "encoding")]
mod encoders;
mod format;
#[cfg(feature = "hardware")]
mod hw;
#[cfg(feature = "mmap")]
mod mapped_file;
mod new_file;
pub mod pictures;
pub mod probe;
#[cfg(feature = "quality")]
pub mod quality;
#[cfg(feature = "repair")]
pub mod repair;
#[cfg(any(
    feature = "mp4",
    feature = "mkv",
    feature = "avi",
    feature = "mpegts",
    feature = "mpegps",
    feature = "flv",
    feature = "ogg",
    feature = "mxf",
    feature = "av1",
    feature = "repair"
))]
mod search;
mod seconds;
#[cfg(feature = "similar")]
pub mod similar;
mod threads;
#[cfg(feature = "transcode")]
pub mod transcode;
mod video_reader;

pub use control::{Control, Meter, Progress, Stage, Unit};
pub use error::{Error, Result};
pub use format::ContainerFormat;
pub use imagia::Image;
pub use limits::{Cancel, Limits};
#[cfg(feature = "mmap")]
pub use mapped_file::MappedFile;
pub use new_file::{Existing, NewFile, is_windows_pipe};
pub use reader::ByteReader;
pub use threads::Threads;
pub use video_reader::{VideoPackets, VideoReader};

pub use crate::decoders::common::{ColorChange, media, names::UnknownName};
use crate::decoders::common::{error, limits, reader, rgb};
