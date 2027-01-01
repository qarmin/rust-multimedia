//! The popular formats against the newest versions of their usual Rust and C libraries, in one process on one thread.

pub mod cases;
pub mod measure;
pub mod pictures;
pub mod rivals;
mod webp_c;

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
