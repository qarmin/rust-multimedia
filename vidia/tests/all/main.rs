//! The tests of the whole library, as one program, because linking the library into one for each file takes minutes.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)] // clippy.toml allows them in tests, but clippy finds only those of the workspace root

mod captions;
mod check;
mod colors;
mod control;
mod corpus;
mod crop;
mod damaged_fields;
mod damaged_pictures;
mod edit;
mod encode;
mod encrypted;
mod index_times;
mod late_start;
mod losses;
mod lost_description;
mod lost_index;
mod mp4_of_gstreamer;
mod mux_sound;
mod ogg;
mod pictures;
mod references;
mod remux;
mod repair;
mod shape;
mod similar;
mod slice_order;
mod smart;
mod spread;
mod stand_ins;
mod support;
mod transcode;
mod transfers;
mod unfinished;
