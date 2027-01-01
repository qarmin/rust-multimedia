//! One program for all tests with files, so that they are linked once.
#![allow(clippy::unwrap_used, clippy::indexing_slicing)] // clippy.toml allows them in tests, but clippy finds only those of the workspace root
#![cfg(all(
    feature = "containers",
    feature = "codecs",
    feature = "repair",
    feature = "cut",
    feature = "hash",
    feature = "tags"
))]

mod ac3_damage;
mod adts;
mod analyze;
mod ape;
mod asf;
mod avi_damage;
mod cancel;
mod channel_order;
mod chapters;
mod check;
mod conceal;
mod corpus;
mod cut;
mod czkawka;
mod descriptions;
mod dsd;
mod fingerprint;
mod flac_damage;
mod flv_damage;
mod hash;
mod headless_ogg;
mod headless_wav;
mod hostile;
mod lost_start;
mod matroska_damage;
mod mp4_damage;
mod mp4_of_gstreamer;
mod mpeg_damage;
mod musepack;
mod ogg_damage;
mod ogg_skeleton;
mod old_quicktime;
mod open_ends;
mod overview;
mod packed;
mod ps_damage;
mod repair;
mod salvage;
mod sample_rate;
mod samples;
mod sbc;
mod speex;
mod stream;
mod tags;
mod truehd;
mod ts_damage;
mod ts_rtp;
mod ts_tables;
mod undecoded;
mod unfinished;
mod verify;
mod wavpack;
mod wrong_times;
