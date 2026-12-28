//! The samples of `tests/corpus` decoded by a library without the standard library, whose mathematics come from `libm`: lossless ones to the last bit, lossy ones as near to ffmpeg as with it.
#![cfg(all(not(feature = "std"), feature = "containers", feature = "codecs"))]

#[path = "suite/corpus.rs"]
mod corpus;
#[cfg(feature = "fingerprint")]
#[path = "suite/fingerprint.rs"]
mod fingerprint;
#[expect(dead_code, reason = "helpers for other tests of the suite")]
#[path = "suite/samples.rs"]
mod samples;
