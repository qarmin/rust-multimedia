//! Fingerprints of made up music, compared with Chromaprint and with each other.

use std::{f32::consts::TAU, time::Duration};

use aldio::{
    Control,
    fingerprint::{
        CompareOptions, Fingerprint, Fingerprinter, Index, Match, Relation, RelationLimits, Shared,
        compare as compare_with,
    },
};

pub(crate) const RATE: u32 = 44100;

/// What `ffmpeg -f chromaprint` 8.0.1 prints for [`music`] with the seed 1 and 8 seconds, written as WAV with 16 bits.
const EXPECTED: &str = "AQAAK0qUUVaFQEe-nKjV5miaI3agfRfyw4wWXGk-7PGQvHqGnAueSMR7uBeDWuHwZXjYQ4zO43moBN8pzA--w2OWILtyJCrxhBGeJheq5gxchwl6CglyXDLYSDnORiou5WiOSDyPpDt6AECIAEYxRoQBgABAEDFCEEAQEAYAQoAQihUJGJMGOAs";

struct Random(u32);

impl Random {
    fn below(&mut self, limit: u32) -> u32 {
        self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12345);
        (self.0 >> 16) % limit
    }
}

/// Chords of three tones that fade, a new one every third of a second.
pub(crate) fn music(seed: u32, seconds: usize) -> Vec<f32> {
    const CHORD: usize = RATE as usize / 3;
    let mut random = Random(seed.wrapping_mul(7919));
    let mut samples = vec![0.0; seconds * RATE as usize];
    for chord in samples.chunks_mut(CHORD) {
        for _ in 0..3 {
            let frequency = 110.0 * (random.below(36) as f32 / 12.0).exp2();
            for (index, sample) in chord.iter_mut().enumerate() {
                let time = index as f32 / RATE as f32;
                let fade = 0.2 * (1.0 - index as f32 / CHORD as f32);
                *sample += fade * ((TAU * frequency * time).sin() + 0.5 * (2.0 * TAU * frequency * time).sin());
            }
        }
    }
    let round = |sample: f32| (sample * 32768.0).round().clamp(-32768.0, 32767.0) / 32768.0;
    samples.into_iter().map(round).collect()
}

fn fingerprint(samples: &[f32]) -> Fingerprint {
    let mut fingerprinter = Fingerprinter::new(RATE, 1).unwrap();
    // The size of the pieces must not matter.
    samples.chunks(1000).for_each(|piece| fingerprinter.push(piece));
    fingerprinter.finish()
}

fn compare(first: &Fingerprint, second: &Fingerprint) -> Vec<Match> {
    compare_with(first, second, &CompareOptions::default()).unwrap()
}

#[test]
fn equal_to_chromaprint() {
    let found = fingerprint(&music(1, 8));
    let expected: Fingerprint = EXPECTED.parse().unwrap();
    assert_eq!(found.words.len(), expected.words.len());
    let errors: u32 = found
        .words
        .iter()
        .zip(&expected.words)
        .map(|(a, b)| (a ^ b).count_ones())
        .sum();
    assert!(errors <= 2, "{errors} bits differ from {}", found.to_text());
}

#[test]
fn finds_a_part_of_another_song() {
    let (first, second) = (music(1, 40), music(2, 40));
    let start = 13 * RATE as usize;
    let mut mixed = second[..10 * RATE as usize].to_vec();
    // Quieter, with another sound over it.
    let noise = music(3, 20);
    let part = first[start..].iter().zip(&noise);
    mixed.extend(part.map(|(sample, noise)| 0.5 * sample + 0.03 * noise));
    let (first, second, mixed) = (fingerprint(&first), fingerprint(&second), fingerprint(&mixed));

    assert_eq!(compare(&first, &second), []);
    let matches = compare(&first, &mixed);
    assert_eq!(matches.len(), 1, "{matches:?}");
    let shift = matches[0].first.start.as_secs_f64() - matches[0].second.start.as_secs_f64();
    assert!((shift - 3.0).abs() < 0.2, "{matches:?}");
    let len = matches[0]
        .first
        .end
        .checked_sub(matches[0].first.start)
        .unwrap()
        .as_secs_f64();
    assert!((14.0..=20.0).contains(&len), "{matches:?}");
    assert!(matches[0].similarity > 0.6, "{matches:?}");
    assert!(matches[0].difference < 6.4, "{matches:?}");
    assert_eq!(Match::total_duration(&matches), matches[0].duration());
    let twice = [matches[0].clone(), matches[0].clone()];
    assert_eq!(Match::total_duration(&twice), matches[0].duration());
    let limited = CompareOptions {
        max_difference: matches[0].difference + 0.05,
        is_whole_part_limited: true,
        ..CompareOptions::default()
    };
    let found = compare_with(&first, &mixed, &limited).unwrap();
    assert!(
        found.iter().all(|part| part.difference <= limited.max_difference),
        "{found:?}"
    );
    assert!(!found.is_empty());
    let too_strict = CompareOptions {
        max_difference: matches[0].difference / 2.0,
        ..limited
    };
    assert!(compare_with(&first, &mixed, &too_strict).unwrap().is_empty());
    let strict = CompareOptions {
        min_duration: Duration::from_secs(25),
        ..CompareOptions::default()
    };
    // Half of a file that is shorter than twice the limit would be enough.
    let longer = |start: &Fingerprint, end: &Fingerprint| Fingerprint {
        words: [start.words.clone(), end.words.clone()].concat(),
    };
    let (first_longer, mixed_longer) = (longer(&first, &fingerprint(&music(4, 40))), longer(&mixed, &second));
    assert_eq!(compare(&first_longer, &mixed_longer).len(), 1);
    assert_eq!(compare_with(&first_longer, &mixed_longer, &strict).unwrap(), []);

    let silence = fingerprint(&vec![0.0; 20 * RATE as usize]);
    let index = Index::new(vec![first, silence, second, mixed.clone()], &Control::default()).unwrap();
    let options = CompareOptions::default();
    let files = |found: Vec<aldio::fingerprint::Similar>| found.iter().map(|similar| similar.file).collect::<Vec<_>>();
    assert_eq!(files(index.search(&mixed, &options).unwrap()), [0, 2, 3]);
    assert_eq!(files(index.similar_behind(0, &options).unwrap()), [3]);
    assert_eq!(files(index.similar_behind(2, &options).unwrap()), [3]);
    assert!(index.search(&Fingerprint::default(), &options).unwrap().is_empty());

    // An index of many words is built in another way.
    const WORDS_OF_MANY: u32 = 100_000;
    let other_sound = Fingerprint {
        words: (0..WORDS_OF_MANY).map(|word| word.wrapping_mul(0x9e37_79b9)).collect(),
    };
    let large = Index::new([index.files(), &[other_sound]].concat(), &Control::default()).unwrap();
    for file in index.files() {
        let [found, expected] = [&large, &index].map(|index| index.search(file, &options).unwrap());
        assert_eq!(found, expected);
    }
}

#[test]
fn odd_sound_does_no_harm() {
    assert!(fingerprint(&[]).words.is_empty());
    let odd: Vec<_> = (0..200_000)
        .map(|index| [f32::NAN, f32::INFINITY, 1e30, -1e30][index % 4])
        .collect();
    assert!(!fingerprint(&odd).words.is_empty());
    Fingerprinter::new(u32::MAX, 1).unwrap_err();
    let mut slow = Fingerprinter::new(1, 1).unwrap();
    slow.push(&[0.5; 100]);
    assert!(slow.finish().words.len() < 1000);
}

#[cfg(feature = "serde")]
#[test]
fn fingerprints_can_be_stored() {
    let fingerprint = Fingerprint {
        words: vec![1, 2, u32::MAX],
    };
    let text = serde_json::to_string(&fingerprint).unwrap();
    assert_eq!(text, "[1,2,4294967295]");
    assert_eq!(serde_json::from_str::<Fingerprint>(&text).unwrap(), fingerprint);
}

fn relation(first: &[f32], second: &[f32]) -> Relation {
    let (first, second) = (fingerprint(first), fingerprint(second));
    let shared = Shared::new(&first, &second, &compare(&first, &second));
    let mirrored = Shared::new(&second, &first, &compare(&second, &first));
    let limits = RelationLimits::default();
    let other_way = match mirrored.relation(&limits) {
        Relation::FirstContainsSecond => Relation::SecondContainsFirst,
        Relation::SecondContainsFirst => Relation::FirstContainsSecond,
        same => same,
    };
    assert_eq!(shared.relation(&limits), other_way, "{shared:?} {mirrored:?}");
    shared.relation(&limits)
}

#[test]
fn tells_what_two_files_have_in_common() {
    const SECOND: usize = RATE as usize;
    let (song, other) = (music(5, 60), music(6, 60));
    let louder: Vec<_> = song.iter().map(|sample| (sample * 4.0).clamp(-1.0, 1.0)).collect();
    let noisy: Vec<_> = song.iter().zip(&other).map(|(a, b)| a + 0.05 * b).collect();
    let start_is_missing = &song[2 * SECOND..];
    for copy in [&song, &louder, &noisy, start_is_missing] {
        assert_eq!(relation(&song, copy), Relation::Same);
    }

    let surrounded = [&other[..20 * SECOND], &song, &other[20 * SECOND..40 * SECOND]].concat();
    for part in [&song[..30 * SECOND], &song[25 * SECOND..40 * SECOND]] {
        assert_eq!(relation(&song, part), Relation::FirstContainsSecond);
    }
    assert_eq!(relation(&song, &surrounded), Relation::SecondContainsFirst);

    let half = [&song[..30 * SECOND], &other[..30 * SECOND]].concat();
    assert_eq!(relation(&song, &half), Relation::Overlap);
    assert_eq!(relation(&song, &other), Relation::Different);
    assert_eq!(relation(&song, &[]), Relation::Different);
}

#[test]
fn silence_is_nothing_in_common() {
    const SECOND: usize = RATE as usize;
    let silence = vec![0.0; 40 * SECOND];
    let (song, other) = (music(7, 20), music(8, 20));
    let around = |sound: &[f32]| [&sound[..10 * SECOND], &silence, &sound[10 * SECOND..]].concat();
    assert_eq!(relation(&around(&song), &around(&other)), Relation::Different);
    assert_eq!(relation(&around(&song), &around(&song)), Relation::Same);
    // The silence at the end of a file does not make its sound a smaller part.
    let ending = [song.as_slice(), &silence].concat();
    assert_eq!(relation(&ending, &song), Relation::Same);
    let (first, second) = (fingerprint(&ending), fingerprint(&song));
    let matches = compare(&first, &second);
    assert!(matches[0].duration() < Duration::from_secs(21), "{matches:?}");
}

#[test]
fn an_application_chooses_the_limits() {
    let shared = Shared {
        first: 0.9,
        second: 0.3,
        duration: Duration::from_secs(20),
    };
    let limits = |same, contained, overlap| RelationLimits {
        same,
        contained,
        overlap,
    };
    for (limits, expected) in [
        (RelationLimits::default(), Relation::SecondContainsFirst),
        (limits(0.3, 0.8, 0.0), Relation::Same),
        (limits(0.8, 0.95, 0.5), Relation::Overlap),
        (limits(0.8, 0.95, 0.92), Relation::Different),
    ] {
        assert_eq!(shared.relation(&limits), expected, "{limits:?}");
    }
    let nothing = Shared::default().relation(&limits(0.0, 0.0, 0.0));
    assert_eq!(nothing, Relation::Different);
}

#[test]
fn parts_stay_inside_of_the_files() {
    const SILENT_WORD: u32 = 0x256d_f977;
    let mut random = Random(77);
    let mut found_parts = 0;
    for round in 0..300 {
        let mut words = |len: u32| -> Vec<u32> {
            let silent = random.below(4);
            (0..len)
                .map(|_| {
                    if random.below(4) < silent {
                        SILENT_WORD
                    } else {
                        random.below(30) << 13 | random.below(3)
                    }
                })
                .collect()
        };
        let common = words(round);
        let [first, second] = [round % 7, round % 50].map(|len| Fingerprint {
            words: [words(len), common.clone(), words(len / 2)].concat(),
        });
        let matches = compare(&first, &second);
        found_parts += matches.len();
        for found in &matches {
            assert!(found.first.end <= first.duration() && found.second.end <= second.duration());
            assert!(
                found.duration() > Duration::ZERO && found.difference <= 32.0,
                "{found:?}"
            );
        }
        let shared = Shared::new(&first, &second, &matches);
        assert!(shared.first <= 1.0 && shared.second <= 1.0, "{shared:?}");
        assert_eq!(shared.duration.is_zero(), matches.is_empty(), "{shared:?} {matches:?}");
    }
    assert!(found_parts > 100, "{found_parts}");
}
