//! The decoders, a module for each codec behind its feature, and in `common` what they share. `codecs` opens them.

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
        reason = "a codec offers all that the rest of the library may ask for, which a few features do not"
    )
)]

#[cfg(feature = "av1")]
pub(crate) mod av1;
pub(crate) mod common;
#[cfg(feature = "dnxhd")]
pub(crate) mod dnxhd;
#[cfg(feature = "dv")]
pub(crate) mod dv;
#[cfg(feature = "ffv1")]
pub(crate) mod ffv1;
#[cfg(feature = "h264")]
pub(crate) mod h264;
#[cfg(feature = "hevc")]
pub(crate) mod hevc;
#[cfg(feature = "mjpeg")]
pub(crate) mod mjpeg;
#[cfg(feature = "mpeg2")]
pub(crate) mod mpeg2;
#[cfg(feature = "mpeg4")]
pub(crate) mod mpeg4;
#[cfg(feature = "prores")]
pub(crate) mod prores;
#[cfg(all(test, feature = "containers"))]
pub(crate) mod testing;
#[cfg(feature = "theora")]
pub(crate) mod theora;
#[cfg(feature = "vc1")]
pub(crate) mod vc1;
#[cfg(feature = "vp8")]
pub(crate) mod vp8;
#[cfg(feature = "vp9")]
pub(crate) mod vp9;
