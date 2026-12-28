//! The chunk `iXML` of recorders: texts right below the root, and the names of the tracks.

use std::ops::Range;

use super::{Field, TagKey, data::MAX_ITEMS};
use crate::{control::Cancel, error::Result};

/// Texts that are written. Others, such as numbers of files, belong to the recording and not to those who describe it.
const WRITTEN: [&str; 9] = [
    "PROJECT",
    "SCENE",
    "TAKE",
    "TAPE",
    "CIRCLED",
    "NO_GOOD",
    "WILD_TRACK",
    "NOTE",
    "UBITS",
];
/// Without anything in it.
pub(super) const EMPTY: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<BWFXML></BWFXML>";
const TRACKS: &str = "TRACK_LIST";
const TRACK: &str = "TRACK";
/// No program puts elements deeper into each other.
const MOST_DEPTH: usize = 64;
/// The sign itself comes last, so that nothing is replaced twice.
const SIGNS: [(&str, &str); 5] = [
    ("&lt;", "<"),
    ("&gt;", ">"),
    ("&quot;", "\""),
    ("&apos;", "'"),
    ("&amp;", "&"),
];

/// An element with nothing but text in it.
struct Leaf<'a> {
    name: &'a str,
    /// Which one in the list of tracks it describes, counted from 1. `None` right below the root.
    track: Option<usize>,
    place: Range<usize>,
    text: &'a str,
}

#[derive(Default)]
struct Leaves<'a> {
    list: Vec<Leaf<'a>>,
    /// Where the last element of the root ends.
    end: Option<usize>,
}

fn leaves<'a>(xml: &'a str, cancel: &Cancel) -> Result<Leaves<'a>> {
    let mut found = Leaves::default();
    let mut open: Vec<(&str, usize)> = Vec::new();
    let mut tracks = 0;
    let mut has_only_text = false;
    let mut place = 0;
    while let Some(rest) = xml.get(place..)
        && let Some((text, behind)) = rest.split_once('<')
    {
        cancel.check()?;
        let mark = if behind.starts_with("!--") {
            "-->"
        } else if behind.starts_with("![CDATA[") {
            "]]>"
        } else {
            ">"
        };
        let Some((element, _)) = behind.split_once(mark) else {
            break;
        };
        let start = place + text.len();
        place = start + 1 + element.len() + mark.len();
        if element.starts_with('/') {
            let Some((name, opened)) = open.pop() else {
                continue;
            };
            let track = match open.as_slice() {
                [] => {
                    found.end = Some(start);
                    continue;
                }
                [_] => Some(None),
                [_, (TRACKS, _), (TRACK, _)] => Some(Some(tracks)),
                _ => None,
            };
            if std::mem::take(&mut has_only_text)
                && let Some(track) = track
                && found.list.len() < MAX_ITEMS
            {
                found.list.push(Leaf {
                    name,
                    track,
                    place: opened..place,
                    text,
                });
            }
            continue;
        }
        has_only_text = false;
        if element.starts_with(['!', '?']) || element.ends_with('/') {
            continue;
        }
        if open.len() >= MOST_DEPTH {
            break;
        }
        open.push((element.split_whitespace().next().unwrap_or_default(), start));
        has_only_text = true;
        tracks += usize::from(matches!(open.as_slice(), [_, (TRACKS, _), (TRACK, _)]));
    }
    Ok(found)
}

/// Fields of tracks have names such as `TRACK_2_NAME`.
pub(super) fn fields(xml: &str, cancel: &Cancel) -> Result<Vec<Field>> {
    let found = leaves(xml, cancel)?;
    let field = |leaf: &Leaf<'_>| {
        let name = match leaf.track {
            None => leaf.name.to_owned(),
            Some(track) => format!("{TRACK}_{track}_{}", leaf.name),
        };
        let value = unescape(leaf.text.trim());
        (!value.is_empty()).then(|| Field {
            key: TagKey::Custom(name.clone()),
            name,
            value,
        })
    };
    Ok(found.list.iter().filter_map(field).collect())
}

fn written(key: &TagKey) -> Option<&'static str> {
    WRITTEN
        .into_iter()
        .find(|name| key.is_same(&TagKey::Custom((*name).to_owned())))
}

/// Without a text that may be written, `None` when nothing changes.
pub(super) fn without(xml: &str, key: &TagKey, cancel: &Cancel) -> Result<Option<String>> {
    let Some(name) = written(key) else {
        return Ok(None);
    };
    let found = leaves(xml, cancel)?;
    let mut left = String::new();
    let mut end = 0;
    let old = |leaf: &&Leaf<'_>| leaf.track.is_none() && leaf.name == name;
    for leaf in found.list.iter().filter(old) {
        left.push_str(xml.get(end..leaf.place.start).unwrap_or_default());
        end = leaf.place.end;
    }
    left.push_str(xml.get(end..).unwrap_or_default());
    Ok((end > 0).then_some(left))
}

/// With another text behind all others, `None` when it has no place.
pub(super) fn with(xml: &str, key: &TagKey, value: &str, cancel: &Cancel) -> Result<Option<String>> {
    let (Some(name), Some(end)) = (written(key), leaves(xml, cancel)?.end) else {
        return Ok(None);
    };
    let (Some(before), Some(behind)) = (xml.get(..end), xml.get(end..)) else {
        return Ok(None);
    };
    Ok(Some(format!("{before}<{name}>{}</{name}>{behind}", escape(value))))
}

fn unescape(text: &str) -> String {
    SIGNS
        .iter()
        .fold(text.to_owned(), |text, (name, sign)| text.replace(name, sign))
}

fn escape(text: &str) -> String {
    SIGNS
        .iter()
        .rev()
        .fold(text.to_owned(), |text, (name, sign)| text.replace(sign, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    const XML: &str = "<?xml version=\"1.0\"?><BWFXML><SCENE>1 &amp;lt; 2</SCENE><!-- <TAKE>9</TAKE> --><TAKE>3</TAKE><EMPTY/>\
        <TRACK_LIST><TRACK_COUNT>2</TRACK_COUNT><TRACK><NAME>left</NAME></TRACK><TRACK><NAME>right</NAME></TRACK></TRACK_LIST>\
        <NOTE a=\"b\">x</NOTE></BWFXML>";

    fn read(xml: &str) -> Vec<(String, String)> {
        let fields = fields(xml, &Cancel::default()).unwrap();
        fields.into_iter().map(|field| (field.name, field.value)).collect()
    }

    fn key(name: &str) -> TagKey {
        TagKey::Custom(name.to_owned())
    }

    #[test]
    fn texts_below_the_root_and_names_of_tracks_are_read() {
        let expected = [
            ("SCENE", "1 &lt; 2"),
            ("TAKE", "3"),
            ("TRACK_1_NAME", "left"),
            ("TRACK_2_NAME", "right"),
            ("NOTE", "x"),
        ];
        assert_eq!(
            read(XML),
            expected.map(|(name, value)| (name.to_owned(), value.to_owned()))
        );
        for end in 0..XML.len() {
            read(XML.get(..end).unwrap());
        }
        assert!(read("</a></b></c>").is_empty());
        assert!(read(&"<a>".repeat(1000)).is_empty());
    }

    #[test]
    fn texts_are_replaced() {
        let cancel = Cancel::default();
        let less = without(XML, &key("take"), &cancel).unwrap().unwrap();
        assert!(!read(&less).iter().any(|(name, _)| name == "TAKE"));
        assert_eq!(less.len(), XML.len() - "<TAKE>3</TAKE>".len());
        let more = with(&less, &key("TAKE"), "4 < 5 & \"6\"", &cancel).unwrap().unwrap();
        assert_eq!(
            read(&more).last(),
            Some(&("TAKE".to_owned(), "4 < 5 & \"6\"".to_owned()))
        );
        assert!(more.ends_with("</BWFXML>"));
        assert!(with(XML, &key("FAMILY_UID"), "1", &cancel).unwrap().is_none());
        assert!(with("", &key("TAKE"), "1", &cancel).unwrap().is_none());
        let first = with(EMPTY, &key("TAKE"), "1", &cancel).unwrap().unwrap();
        assert_eq!(read(&first), [("TAKE".to_owned(), "1".to_owned())]);
        assert!(without(XML, &TagKey::Title, &cancel).unwrap().is_none());
    }
}
