//! Signatures and grouping over the generated films.
#![cfg(all(
    feature = "similar",
    feature = "h264",
    feature = "hevc",
    feature = "vp9",
    feature = "containers"
))]

use std::{fs, path::Path, time::Duration};

use widoe::{
    Cancel, Control, Limits, Threads, VideoReader,
    similar::{ClipOptions, CompareOptions, Relation, Signature, SignatureOptions, compare, find_similar},
};

const FILMS: [&str; 7] = [
    "first.mp4",
    "first_boxed.webm",
    "first_mirrored.mkv",
    "first_clip.mkv",
    "second.mp4",
    "second_square.avi",
    "third.mp4",
];

fn read(name: &str) -> Vec<u8> {
    let corpus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/corpus/similar");
    fs::read(corpus.join(name)).unwrap()
}

fn signatures(options: &SignatureOptions) -> Vec<Signature> {
    FILMS
        .iter()
        .map(|name| Signature::new(&read(name), options).unwrap())
        .collect()
}

/// Names of the files in each group, sorted.
fn groups(signatures: &[Signature], options: &CompareOptions) -> Vec<Vec<&'static str>> {
    let found = find_similar(signatures, options, &Threads::new(2), &Control::default()).unwrap();
    let mut groups: Vec<Vec<_>> = found
        .iter()
        .map(|group| {
            let members = group.members.iter().map(|member| member.index);
            let mut names: Vec<_> = members.chain([group.reference]).map(|index| FILMS[index]).collect();
            names.sort_unstable();
            names
        })
        .collect();
    groups.sort_unstable();
    groups
}

#[test]
fn the_same_film_is_found_in_other_shapes_and_codecs() {
    let signatures = signatures(&SignatureOptions::default());
    let same = [
        vec!["first.mp4", "first_boxed.webm"],
        vec!["second.mp4", "second_square.avi"],
    ];
    assert_eq!(groups(&signatures, &CompareOptions::default()), same);
    let options = CompareOptions {
        mirrored: true,
        ..CompareOptions::default()
    };
    let with_mirrored = [
        vec!["first.mp4", "first_boxed.webm", "first_mirrored.mkv"],
        vec!["second.mp4", "second_square.avi"],
    ];
    assert_eq!(groups(&signatures, &options), with_mirrored);
}

#[test]
fn a_clip_is_found_with_its_place() {
    let options = SignatureOptions {
        clips: true,
        ..SignatureOptions::default()
    };
    let compare_options = CompareOptions {
        clips: Some(ClipOptions::default()),
        ..CompareOptions::default()
    };
    let sign = |name| Signature::new(&read(name), &options).unwrap();
    let (film, clip, other) = (sign("first.mp4"), sign("first_clip.mkv"), sign("second.mp4"));
    let found = compare(&film, &clip, &compare_options).unwrap();
    let Relation::ClipOf { start } = found.relation else {
        panic!("{found:?}")
    };
    assert!(
        start.abs_diff(Duration::from_secs(1)) < Duration::from_millis(600),
        "{start:?}"
    );
    assert!(matches!(
        compare(&clip, &film, &compare_options).unwrap().relation,
        Relation::Contains { .. }
    ));
    assert_eq!(compare(&other, &clip, &compare_options), None);

    let without = Signature::new(&read("first_clip.mkv"), &SignatureOptions::default()).unwrap();
    assert!(clip.has_scenes() && !without.has_scenes());
    assert_eq!(compare(&film, &without, &compare_options), None);
    let grouped = |signatures: &[Signature]| {
        find_similar(signatures, &compare_options, &Threads::new(2), &Control::default()).map(|groups| groups.len())
    };
    assert_eq!(grouped(&[film.clone(), clip]).unwrap(), 1);
    assert!(matches!(grouped(&[film, without]), Err(widoe::Error::Unsupported(_))));
}

#[test]
fn the_share_of_a_clip_that_has_to_match_counts() {
    let options = SignatureOptions {
        clips: true,
        ..SignatureOptions::default()
    };
    let sign = |name| Signature::new(&read(name), &options).unwrap();
    let (film, spliced) = (sign("first.mp4"), sign("first_half.mp4"));
    let found = |min_match| {
        let options = CompareOptions {
            clips: Some(ClipOptions {
                min_match,
                ..ClipOptions::default()
            }),
            ..CompareOptions::default()
        };
        compare(&film, &spliced, &options).is_some()
    };
    assert!(found(0.4));
    assert!(!found(0.8));
}

#[test]
fn bars_count_only_when_they_are_wanted() {
    let options = SignatureOptions {
        ignore_bars: false,
        ..SignatureOptions::default()
    };
    let signatures = signatures(&options);
    assert_eq!(
        groups(&signatures, &CompareOptions::default()),
        [vec!["second.mp4", "second_square.avi"]]
    );
}

#[test]
fn thumbnails_fit_and_show_the_right_time() {
    let data = read("first.mp4");
    let mut reader = VideoReader::open(&data, Limits::default(), &Cancel::default()).unwrap();
    let early = reader.thumbnail(0.5, 40, 40).unwrap().unwrap();
    assert_eq!((early.width(), early.height()), (40, 30));
    let late = reader.thumbnail(9.0, 1000, 1000).unwrap().unwrap();
    assert_eq!((late.width(), late.height()), (160, 120));
    let again = reader.thumbnail(0.5, 40, 40).unwrap().unwrap();
    assert_eq!(early, again);
    let past_the_end = reader.thumbnail(1000.0, 1000, 1000).unwrap().unwrap();
    assert_ne!(late, past_the_end);
}

#[test]
fn cancelling_stops_the_work() {
    let options = SignatureOptions::default();
    options.control.cancel();
    let result = Signature::new(&read("first.mp4"), &options);
    assert!(matches!(result, Err(widoe::Error::Cancelled)));
}

#[cfg(feature = "serde")]
#[test]
fn signatures_survive_storage() {
    let signature = Signature::new(&read("third.mp4"), &SignatureOptions::default()).unwrap();
    let text = serde_json::to_string(&signature).unwrap();
    assert_eq!(serde_json::from_str::<Signature>(&text).unwrap(), signature);
}
