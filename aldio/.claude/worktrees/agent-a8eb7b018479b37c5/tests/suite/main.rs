//! One program for all tests with files, so that they are linked once.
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
mod cancel;
mod check;
mod corpus;
mod cut;
mod fingerprint;
mod flac_damage;
mod flv_damage;
mod hash;
mod hostile;
mod lost_start;
mod matroska_damage;
mod mp4_damage;
mod mpeg_damage;
mod musepack;
mod ogg_damage;
mod repair;
mod salvage;
mod samples;
mod sbc;
mod speex;
mod tags;
mod ts_damage;
mod undecoded;
mod wavpack;
