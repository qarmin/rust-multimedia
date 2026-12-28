//! Recordings that stop, and films that are split, without a look at the frames of the sound.

use audia::{
    ReaderOptions,
    check::{CheckOptions, Verdict, check},
    decode,
};

use crate::samples::{MPEG_PS, MPEG_TS_LATM, MPEG_TS_OPUS, MPEG_TS_PCM, samples};

const PACK_START: [u8; 4] = [0, 0, 1, 0xba];

fn verdict(data: &[u8]) -> Verdict {
    check(data, &CheckOptions::default()).unwrap().verdict
}

fn sound(data: &[u8]) -> Vec<f32> {
    let sound = decode::<f32>(data, &ReaderOptions::default()).unwrap();
    assert!(sound.problems.is_empty(), "{:?}", sound.problems);
    sound.samples
}

/// The file ends at one of `ends`, and the sound in front of it is that of the whole file. Tells whether some of it was left out.
fn stop_at(name: &str, data: &[u8], ends: impl Iterator<Item = usize>) -> bool {
    let whole = sound(data);
    let mut is_shorter = false;
    for end in ends {
        let part = &data[..end];
        assert_eq!(verdict(part), Verdict::Intact, "{name} up to {end}");
        let part = sound(part);
        assert!(part[..] == whole[..part.len()], "{name} up to {end}");
        is_shorter |= part.len() < whole.len();
    }
    is_shorter
}

#[test]
fn a_recording_of_mpeg_ts_may_stop_behind_any_packet() {
    const ENDS: usize = 40;
    let mut shorter = 0;
    for directory in ["mpegts", MPEG_TS_LATM, MPEG_TS_PCM, MPEG_TS_OPUS] {
        for sample in samples(directory) {
            let data = &sample.data;
            let stride = if sample.name.ends_with(".m2ts") { 192 } else { 188 };
            let count = data.len() / stride;
            let ends = (1..ENDS.min(count / 2)).map(|left_out| (count - left_out) * stride);
            shorter += usize::from(stop_at(&sample.name, data, ends));
            assert_eq!(verdict(&data[..data.len() - stride - 50]), Verdict::Damaged);
        }
    }
    assert!(shorter > 5, "{shorter}");
}

#[test]
fn a_film_may_be_split_in_front_of_any_pack() {
    const ENDS: usize = 12;
    let mut shorter = 0;
    for sample in samples(MPEG_PS) {
        let data = &sample.data;
        let packs = data.windows(4).enumerate();
        let mut packs: Vec<_> = packs
            .filter(|(_, bytes)| *bytes == PACK_START)
            .map(|(at, _)| at)
            .collect();
        packs.drain(..(packs.len() / 2).max(2));
        shorter += usize::from(stop_at(&sample.name, data, packs.into_iter().rev().take(ENDS)));
    }
    assert!(shorter > 0);
}
