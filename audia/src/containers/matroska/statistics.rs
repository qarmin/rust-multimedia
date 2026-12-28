//! Tags that count the whole sound, as mkvmerge and ffmpeg write them for every track. In a part of a file they would be wrong.

use super::{
    ebml::Element,
    ids::{CHECKSUM, SIMPLE_TAG, TAG, TAG_NAME, VOID},
};

const NAMES: [&[u8]; 4] = [b"BPS", b"DURATION", b"NUMBER_OF_FRAMES", b"NUMBER_OF_BYTES"];
/// Names of what tells which of the above were written, by whom and when.
const PREFIX: &[u8] = b"_STATISTICS_";
/// Older versions of mkvmerge add the language.
const LANGUAGE_SEPARATOR: u8 = b'-';

/// Turns them into unused room inside of the body of the element with all tags, whose length stays. Checksums that do not fit any more go as well. Tells whether there were some.
pub(super) fn remove(tags: &mut [u8]) -> bool {
    let mut is_changed = false;
    each(tags, |id, whole, body| {
        if id == TAG
            && let Some(tag) = whole.get_mut(body..)
        {
            is_changed |= remove_from(tag);
        }
    });
    if is_changed {
        void_checksums(tags);
    }
    is_changed
}

fn remove_from(tag: &mut [u8]) -> bool {
    let mut is_changed = false;
    each(tag, |id, whole, body| {
        if id == SIMPLE_TAG && is_statistic(whole.get_mut(body..).unwrap_or_default()) {
            void(whole);
            is_changed = true;
        }
    });
    if is_changed {
        void_checksums(tag);
    }
    is_changed
}

fn void_checksums(data: &mut [u8]) {
    each(data, |id, whole, _| {
        if id == CHECKSUM {
            void(whole);
        }
    });
}

fn is_statistic(simple_tag: &mut [u8]) -> bool {
    let mut is_statistic = false;
    each(simple_tag, |id, whole, body| {
        if id == TAG_NAME {
            let name = whole.get(body..).unwrap_or_default();
            let end = name.iter().position(|&byte| matches!(byte, 0 | LANGUAGE_SEPARATOR));
            let plain = name.get(..end.unwrap_or(name.len())).unwrap_or(name);
            is_statistic |= name.starts_with(PREFIX) || NAMES.contains(&plain);
        }
    });
    is_statistic
}

/// Hands on the identifier of every element, all of its bytes and where its body begins in them, up to the first one that is broken.
fn each(mut data: &mut [u8], mut use_element: impl FnMut(u32, &mut [u8], usize)) {
    while let Some(element) = Element::parse(data, 0) {
        let end = element.end().and_then(|end| usize::try_from(end).ok());
        let Some(end) = end.filter(|&end| end <= data.len()) else {
            return;
        };
        let (whole, rest) = core::mem::take(&mut data).split_at_mut(end);
        use_element(element.id, whole, element.body as usize);
        data = rest;
    }
}

/// Overwrites an element, which has at least two bytes, with an unused one of the same length.
fn void(whole: &mut [u8]) {
    const SHORT_HEADER_BYTES: usize = 2;
    const LONG_HEADER_BYTES: usize = 9;
    /// All bits of a size of one byte mean that it is not known.
    const MOST_SHORT: usize = 0x7e;
    const SHORT_SIZE: u8 = 0x80;
    const LONG_SIZE: u64 = 1 << 56;
    let len = whole.len();
    whole.fill(0);
    let Some((id, size)) = whole.split_first_mut() else {
        return;
    };
    *id = VOID as u8;
    if len <= SHORT_HEADER_BYTES + MOST_SHORT {
        if let Some(size) = size.first_mut() {
            *size = SHORT_SIZE | (len.saturating_sub(SHORT_HEADER_BYTES)) as u8;
        }
    } else if let Some(size) = size.first_chunk_mut() {
        *size = (LONG_SIZE | (len - LONG_HEADER_BYTES) as u64).to_be_bytes();
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::{super::encode::element, *};

    fn simple(name: &str, value: &[u8]) -> Vec<u8> {
        const TEXT: u32 = 0x4487;
        element(
            SIMPLE_TAG,
            &[element(TAG_NAME, name.as_bytes()), element(TEXT, value)].concat(),
        )
    }

    #[test]
    fn numbers_of_the_whole_sound_become_unused_room() {
        let checksum = element(CHECKSUM, &[1, 2, 3, 4]);
        let title = simple("TITLE", b"a title");
        let long = simple("_STATISTICS_TAGS", &[b'a'; 300]);
        let (rate, length) = (simple("BPS-eng", b"128000"), simple("DURATION", b"1"));
        let tag = [checksum.clone(), rate, title.clone(), length, long];
        let mut tags = [checksum, element(TAG, &tag.concat())].concat();
        let len = tags.len();
        assert!(remove(&mut tags));
        assert_eq!(tags.len(), len);
        let mut found = Vec::new();
        each(&mut tags, |id, whole, body| {
            found.push(id);
            each(&mut whole[body..], |id, whole, _| {
                found.push(id);
                if id == SIMPLE_TAG {
                    assert_eq!(whole, title);
                }
            });
        });
        assert_eq!(found, [VOID, TAG, VOID, VOID, SIMPLE_TAG, VOID, VOID]);
    }

    #[test]
    fn other_tags_and_broken_ones_stay() {
        let mut tags = [
            element(CHECKSUM, &[1, 2, 3, 4]),
            element(TAG, &simple("DURATIONS", b"1")),
        ]
        .concat();
        let old = tags.clone();
        assert!(!remove(&mut tags));
        assert_eq!(tags, old);
        let mut tags = element(TAG, &simple("BPS", b"1"));
        tags.pop();
        let old = tags.clone();
        assert!(!remove(&mut tags));
        assert_eq!(tags, old);
    }
}
