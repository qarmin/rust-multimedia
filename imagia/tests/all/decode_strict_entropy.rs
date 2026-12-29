//! `Decode::strict` notices damage inside entropy-coded data: the decoder loses its place and has too little or too much data at the end.
#![cfg(all(feature = "jpeg", feature = "webp", feature = "jpeg2000"))]
#![allow(clippy::unwrap_used)]

use std::path::Path;

use imagia::Decode;

const LOST_BYTES: usize = 24;

fn corpus(file: &str) -> Vec<u8> {
    std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus").join(file)).unwrap()
}

/// Zeroes some bytes at every third place in the last half of the file and gives how many percent of the damaged files `check` reports.
fn noticed(file: &str) -> usize {
    let healthy = corpus(file);
    assert!(Decode::new(&healthy).check().is_ok(), "{file}");
    let places = (healthy.len() / 2..healthy.len() - LOST_BYTES - 32).step_by(3);
    let total = places.len();
    let found = places
        .filter(|&at| {
            let mut damaged = healthy.clone();
            damaged[at..at + LOST_BYTES].fill(0);
            Decode::new(&damaged).check().is_err()
        })
        .count();
    found * 100 / total
}

/// The rest decodes to the right number of other pixels, which no decoder can tell from a healthy file; Huffman codes find their place again most often.
#[test]
fn zeroed_data_is_noticed() {
    for (file, least_percent) in [
        ("jpeg/src00-64x48-420-q90.jpg", 35),
        ("jpeg/src00-64x48-420-restart-rows.jpg", 33),
        ("jpeg/src00-64x48-420-q50-progressive.jpg", 88),
        ("jpeg/src00-64x48-cjpeg-12bit.jpg", 75),
        ("jpeg/src00-64x48-cjpeg-12bit-restart.jpg", 75),
        ("jpeg/src00-64x48-cjpeg-arithmetic.jpg", 85),
        ("jpeg/src00-64x48-cjpeg-arithmetic-420-restart.jpg", 90),
        ("jpeg/src00-64x48-cjpeg-arithmetic-progressive.jpg", 95),
        ("webp/src00-64x48-lossy-q80.webp", 95),
        ("webp/src00-64x48-cwebp-lossy-partitions3.webp", 93),
        ("webp/src00-64x48-lossless.webp", 98),
        ("jpeg2000/src00-64x48-opj-rgb-lossless-rpcl.j2k", 80),
        ("jpeg2000/src00-64x48-opj-irreversible-q40.j2k", 52),
        ("jpeg2000/src00-64x48-opj-selective-arithmetic-bypass.j2k", 66),
        ("jpeg2000/src00-64x48-opj-reset-termall-segsym.j2k", 86),
    ] {
        let percent = noticed(file);
        assert!(percent >= least_percent, "{file}: {percent} %");
    }
}
