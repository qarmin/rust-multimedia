//! The encoders, a module for each codec behind its feature, the muxers, and in `common` what they share. The public side is `encode`.

#![cfg_attr(
    not(all(
        feature = "containers",
        feature = "codecs",
        feature = "repair",
        feature = "smart-cut",
        feature = "encode",
        feature = "hardware",
        target_os = "linux",
        target_pointer_width = "64"
    )),
    allow(
        dead_code,
        unused_imports,
        unused_macros,
        clippy::allow_attributes,
        reason = "the encoders share more than each of them needs"
    )
)]

#[cfg(feature = "encode-av1")]
pub(crate) mod av1;
pub(crate) mod common;
#[cfg(feature = "encode-ffv1")]
pub(crate) mod ffv1;
#[cfg(feature = "encode-h264")]
pub(crate) mod h264;
#[cfg(feature = "encode-hevc")]
pub(crate) mod hevc;
#[cfg(feature = "encode-mjpeg")]
pub(crate) mod mjpeg;
#[cfg(feature = "encode-mpeg2")]
pub(crate) mod mpeg2;
#[cfg(feature = "encode-mpeg4")]
pub(crate) mod mpeg4;
#[cfg(any(feature = "mux-mp4", feature = "mux-avi", feature = "mux-mkv", feature = "mux-ivf"))]
pub(crate) mod mux;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(feature = "encode-vp8")]
pub(crate) mod vp8;
#[cfg(feature = "encode-vp9")]
pub(crate) mod vp9;
