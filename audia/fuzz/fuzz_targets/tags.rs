//! Reads the tags of any file and changes them; whatever was written has to be read again, and the sound has to stay.
#![no_main]

use std::{io::Cursor, time::Duration};

use audia::{
    ReaderOptions,
    check::{CheckOptions, Verdict, check},
    containers::ContainerFormat,
    hash, probe,
    tags::{self, Chapter, Picture, TagEdit, TagKey, TagOptions},
};
use libfuzzer_sys::fuzz_target;

/// Twice of what is looked at to recognize a format.
const SURE_BYTES: usize = 1 << 14;

fuzz_target!(|data: &[u8]| {
    let options = TagOptions {
        control: audia_fuzz::control(),
        pictures: true,
    };
    drop(tags::read(data, &options));
    drop(audia::overview(data, &options));
    // The length chooses the change, so that every file is a seed as it is.
    let chapter = Chapter {
        start: Duration::from_millis(data.len() as u64),
        end: None,
        title: "chapter".to_owned(),
    };
    let edit = TagEdit {
        is_clear: data.len() % 3 == 0,
        adds_recorder_notes: data.len() % 2 == 0,
        pictures: (data.len() % 2 == 0).then(|| vec![Picture::front(vec![1; 300])]),
        chapters: (data.len() % 5 == 0).then(|| vec![chapter; data.len() % 3]),
        ..TagEdit::default()
    };
    let edit = edit
        .set(TagKey::Title, "t".repeat(data.len() % 50 + 1))
        .set(TagKey::TrackTotal, "7")
        .set(TagKey::Custom("name".to_owned()), "value");
    let Ok(plan) = tags::plan(data, &edit, &options.control) else {
        return;
    };
    let mut out = Cursor::new(Vec::new());
    plan.write(data, &mut out, &options.control)
        .expect("nothing cancels it");
    let out = out.into_inner();
    // A few frames of the free format are only recognized together with what follows them, tags included.
    let is_short = data.len() < SURE_BYTES || out.len() < SURE_BYTES;
    if is_short && probe(data, &options.control).is_ok_and(|info| info.format == ContainerFormat::Mpeg) {
        return;
    }
    let found = tags::read(out.as_slice(), &options).expect("the new file has no tags");
    let title = found.get(&TagKey::Title).expect("the title is missing");
    assert!(title.starts_with('t'));
    // Wrong tables of MP4 may take the tags themselves for sound.
    let check_options = CheckOptions {
        control: options.control.clone(),
        ..CheckOptions::default()
    };
    if !check(data, &check_options).is_ok_and(|report| report.verdict == Verdict::Intact) {
        return;
    }
    let options = ReaderOptions {
        control: options.control,
        ..ReaderOptions::default()
    };
    if let (Ok(old), Ok(new)) = (hash::coded(data, &options), hash::coded(out.as_slice(), &options)) {
        assert_eq!((old.hash, old.bytes), (new.hash, new.bytes), "the sound changed");
    }
});
