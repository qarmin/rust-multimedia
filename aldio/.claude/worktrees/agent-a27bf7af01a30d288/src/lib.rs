//! Pure-Rust audio demuxing, decoding, integrity checking, repair, tags, hashes and similarity search.
//!
//! Three levels of use: functions on whole sources ([`probe`], [`decode`], [`check`], [`repair`]), [`AudioReader`] that hands out blocks of samples, and [`containers::Demuxer`] with [`codecs::Decoder`] for packets. Every container and codec sits behind its own cargo feature; see `README.md` for the list.
//!
//! ```no_run
//! # fn main() -> aldio::Result<()> {
//! let mut reader = aldio::AudioReader::open("music.wav")?;
//! while let Some(block) = reader.next_block()? {
//!     println!("{:?}: {} interleaved samples", block.time(), block.samples.len());
//! }
//! # Ok(())
//! # }
//! ```

#![cfg_attr(
    not(all(
        feature = "containers",
        feature = "codecs",
        feature = "repair",
        feature = "tags",
        feature = "hash"
    )),
    allow(
        dead_code,
        unused_imports,
        unused_variables,
        clippy::allow_attributes,
        reason = "helpers shared by features that this build leaves out"
    )
)]

#[cfg(feature = "analyze")]
pub mod analyze;
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "adpcm",
    feature = "alac",
    feature = "flac",
    feature = "mp3",
    feature = "musepack",
    feature = "ogg",
    feature = "sbc"
))]
mod bits;
mod bytes;
#[cfg(feature = "check")]
pub mod check;
pub mod codecs;
pub mod containers;
mod control;
#[cfg(any(feature = "ac3", feature = "flac", feature = "mp3", feature = "ogg"))]
mod crc;
#[cfg(feature = "cut")]
pub mod cut;
mod error;
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "nellymoser",
    feature = "vorbis",
    feature = "ogg",
    feature = "opus",
    feature = "fingerprint",
    feature = "analyze"
))]
mod fft;
#[cfg(feature = "fingerprint")]
pub mod fingerprint;
#[cfg(feature = "hash")]
pub mod hash;
#[cfg(any(feature = "aac", feature = "mp3", feature = "musepack"))]
mod huffman;
mod input;
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ape",
    feature = "flac",
    feature = "mp3",
    feature = "musepack",
    feature = "nellymoser",
    feature = "vorbis",
    feature = "opus",
    feature = "ogg",
    feature = "fingerprint",
    feature = "analyze"
))]
mod lanes;
#[cfg(any(feature = "nellymoser", feature = "vorbis", feature = "ogg", feature = "wavpack"))]
mod low_bits;
#[cfg(any(feature = "mp3", feature = "musepack"))]
mod math;
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "nellymoser",
    feature = "vorbis",
    feature = "ogg",
    feature = "opus"
))]
mod mdct;
pub mod media;
#[cfg(any(feature = "repair", feature = "tags"))]
mod output;
mod problem;
mod reader;
#[cfg(feature = "repair")]
pub mod repair;
pub mod samples;
#[cfg(any(
    feature = "aac",
    feature = "ac3",
    feature = "ape",
    feature = "flac",
    feature = "nellymoser",
    feature = "vorbis",
    feature = "opus",
    feature = "ogg",
    feature = "fingerprint",
    feature = "analyze"
))]
mod simd;
#[cfg(any(feature = "repair", feature = "tags"))]
mod slow_file;
mod source;
#[cfg(feature = "tags")]
pub mod tags;
mod threads;
mod whole;

pub use control::{Cancel, Control, Limits, Progress, Stage, Step};
pub use error::{Error, ErrorKind, Result};
pub use problem::{Problem, ProblemKind, Problems};
pub use reader::{AudioReader, Block, NativeBlock, ReaderOptions};
#[cfg(feature = "mmap")]
pub use source::MappedFile;
pub use source::{FileSource, SeekSource, Source};
pub use whole::{Decoded, Info, decode, probe};
