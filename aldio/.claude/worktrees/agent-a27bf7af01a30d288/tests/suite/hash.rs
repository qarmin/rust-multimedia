use aldio::{ReaderOptions, hash};

use crate::samples::{LOSSLESS, samples};

#[test]
fn the_decoded_hash_is_that_of_the_corpus() {
    for sample in LOSSLESS.into_iter().flat_map(samples) {
        let decoded = hash::decoded(sample.data.as_slice(), &ReaderOptions::default()).unwrap();
        assert_eq!(decoded.hash.to_string(), sample.text("md5"), "{}", sample.name);
        assert_eq!(decoded.problems.count(), sample.number("problems"), "{}", sample.name);
    }
}

#[test]
fn the_coded_hash_ignores_tags() {
    let flac = samples("flac");
    let find = |name: &str| flac.iter().find(|sample| sample.name == name).unwrap();
    let tagged = &find("s16_between_tags.flac").data;
    let marker = tagged.windows(4).position(|bytes| bytes == b"fLaC").unwrap();
    let bare = &tagged[marker..tagged.len() - 128 - 51];
    let coded = |data: &[u8]| hash::coded(data, &ReaderOptions::default()).unwrap();
    assert_eq!(coded(tagged), coded(bare));
    assert_ne!(coded(tagged).hash, coded(&find("s16_left_side.flac").data).hash);
}

#[test]
fn the_coded_hash_ignores_the_description() {
    let mpeg = samples("mpeg");
    let sample = mpeg.iter().find(|sample| sample.name == "l3_between_tags.mp3").unwrap();
    let coded = |data: &[u8]| hash::coded(data, &ReaderOptions::default()).unwrap();
    let tag = 10 + 128;
    let info_frame = 144;
    let sound = &sample.data[tag + info_frame..sample.data.len() - 128 - 51];
    assert_eq!(coded(&sample.data), coded(sound));
}

#[test]
fn strict_hashing_refuses_damage() {
    let options = ReaderOptions {
        strict: true,
        ..ReaderOptions::default()
    };
    for sample in samples("wav") {
        let is_damaged = sample.number("problems") > 0;
        let coded = hash::coded(sample.data.as_slice(), &options);
        assert_eq!(
            coded.is_err_and(|error| error.is_damage()),
            is_damaged,
            "{}",
            sample.name
        );
    }
}
