//! The coding of pictures. The tables, the transforms and the contexts of coefficients, vectors and palettes are adapted from rav1d.

mod between;
mod bits;
pub mod block;
pub mod candidates;
mod cdef;
mod cdef_search;
#[allow(warnings, clippy::all, clippy::pedantic, reason = "generated tables")]
#[rustfmt::skip]
pub mod cdf;
mod coef;
pub mod effort;
mod evaluate;
mod grid;
pub mod headers;
mod intra;
#[allow(warnings, clippy::all, clippy::pedantic, reason = "kept as in rav1d")]
#[rustfmt::skip]
mod itx_1d;
mod lanes;
mod levels;
mod lf;
mod lf_search;
mod motion;
pub mod palette;
pub mod picture;
pub mod picture_coder;
pub mod pixel;
mod plan;
mod range;
mod search;
mod shape;
mod symbols;
pub mod syntax;
#[rustfmt::skip]
pub mod tables;
mod transform;
pub mod wave;
