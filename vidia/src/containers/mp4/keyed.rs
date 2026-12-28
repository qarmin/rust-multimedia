//! Metadata of `QuickTime` whose names are texts in a list of keys, as cameras and phones of Apple write it.

use super::{
    account::{DATA, ILST, part_of_meta},
    boxes::{Boxes, FourCc, Mp4Box},
};
use crate::containers::convert::{Story, Topic};

const KEYS: FourCc = *b"keys";
/// In front of the names that Apple defines.
const PREFIX: &str = "com.apple.quicktime.";
const TITLE: &str = "title";
const TOPICS: [(&str, Topic); 10] = [
    ("artist", Topic::Artist),
    ("author", Topic::Artist),
    ("composer", Topic::Composer),
    ("genre", Topic::Genre),
    ("creationdate", Topic::Date),
    ("date", Topic::Date),
    ("comment", Topic::Comment),
    ("description", Topic::Description),
    ("synopsis", Topic::Synopsis),
    ("copyright", Topic::Copyright),
];

/// The names in the order of their numbers.
fn names(keys: &[u8]) -> Vec<&str> {
    /// Version and count.
    const HEAD: usize = 8;
    // a key has the form of a box, with the space of its name in the place of the kind
    let keys = Boxes::new(keys.get(HEAD..).unwrap_or_default(), 0).map_while(Result::ok);
    keys.map(|key| str::from_utf8(key.payload).unwrap_or_default())
        .collect()
}

/// The first value of an item, if it is a text.
fn text_of(item: &[u8]) -> Option<&str> {
    /// Its type and its language.
    const BEFORE_TEXT: usize = 8;
    const IS_UTF8: [u8; 4] = [0, 0, 0, 1];
    let value = Boxes::new(item, 0)
        .map_while(Result::ok)
        .find(|child| child.kind == DATA)?
        .payload;
    let text = value.starts_with(&IS_UTF8).then(|| value.get(BEFORE_TEXT..))??;
    str::from_utf8(text).ok()
}

/// Fills in what the user data did not tell.
pub(super) fn add_to(story: &mut Story, meta: &Mp4Box<'_>) {
    let (Some(keys), Some(items)) = (part_of_meta(meta, KEYS), part_of_meta(meta, ILST)) else {
        return;
    };
    let names = names(keys);
    for item in Boxes::new(items, 0).map_while(Result::ok) {
        // numbers begin at 1
        let number = (u32::from_be_bytes(item.kind) as usize).checked_sub(1);
        let name = number.and_then(|number| names.get(number));
        let (Some(name), Some(text)) = (name, text_of(item.payload)) else {
            continue;
        };
        let name = name.strip_prefix(PREFIX).unwrap_or(name);
        if name == TITLE && story.title.is_empty() {
            text.clone_into(&mut story.title);
        } else if let Some(&(_, topic)) = TOPICS.iter().find(|(known, _)| *known == name) {
            story.add_note(topic, text.to_owned());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        super::{
            account::META,
            assembly::{put, write_box},
        },
        *,
    };
    use crate::containers::convert::Note;

    #[test]
    fn names_are_found_by_their_numbers() {
        const NAMESPACE: FourCc = *b"mdta";
        let named = [
            ("com.apple.quicktime.make", "Camera"),
            ("com.apple.quicktime.title", "Ćma"),
            ("com.apple.quicktime.creationdate", "2026-07-01T10:00:00+0200"),
            ("date", "2025"),
        ];
        let mut out = Vec::new();
        write_box(&mut out, META, |out| {
            write_box(out, KEYS, |out| {
                put(out, 0);
                put(out, named.len() as u32);
                for (name, _) in named {
                    write_box(out, NAMESPACE, |out| out.extend_from_slice(name.as_bytes()));
                }
            });
            write_box(out, ILST, |out| {
                for (number, (_, text)) in (1_u32..).zip(named) {
                    write_box(out, number.to_be_bytes(), |out| {
                        write_box(out, DATA, |out| {
                            put(out, 1);
                            put(out, 0);
                            out.extend_from_slice(text.as_bytes());
                        });
                    });
                }
            });
        });
        let meta = Boxes::new(&out, 0).next().unwrap().unwrap();
        let mut story = Story::default();
        add_to(&mut story, &meta);
        assert_eq!(story.title, "Ćma");
        let expected = Note {
            topic: Topic::Date,
            text: named[2].1.to_owned(),
        };
        assert_eq!(story.notes, [expected]);
    }
}
