//! What an AVI file says about itself, for a file of another container.

use super::{
    AviDemuxer, STRL,
    chunk::{Chunk, FourCc},
};
use crate::containers::convert::{Label, Story, Topic, guessed_text};

const INFO: FourCc = *b"INFO";
/// Name of a stream.
const STRN: FourCc = *b"strn";
const TITLE: FourCc = *b"INAM";
const TOPICS: [(Topic, FourCc); 6] = [
    (Topic::Artist, *b"IART"),
    (Topic::Genre, *b"IGNR"),
    (Topic::Date, *b"ICRD"),
    (Topic::Comment, *b"ICMT"),
    (Topic::Description, *b"ISBJ"),
    (Topic::Copyright, *b"ICOP"),
];

impl AviDemuxer<'_> {
    /// The languages of AVI are numbers that hardly any program writes.
    pub(super) fn label_of(&self, track: u32) -> Label {
        let mut streams = self
            .header
            .children(&self.head)
            .filter(|chunk| chunk.list == Some(STRL));
        let name = streams
            .nth(track as usize)
            .and_then(|stream| stream.child(&self.head, STRN));
        Label {
            name: name.map_or_else(String::new, |name| guessed_text(name.payload(&self.head))),
            ..Label::default()
        }
    }

    /// From the list of texts, which lies next to the header or inside of it.
    pub(super) fn own_story(&self) -> Story {
        let mut story = Story::default();
        let list_in = |parent: &Chunk| parent.children(self.data).find(|chunk| chunk.list == Some(INFO));
        let riff = Chunk::read(self.data, 0).ok();
        let Some(list) = riff.as_ref().and_then(list_in).or_else(|| list_in(&self.header)) else {
            return story;
        };
        let text = |name| {
            list.child(self.data, name)
                .map(|chunk| guessed_text(chunk.payload(self.data)))
        };
        story.title = text(TITLE).unwrap_or_default();
        for (topic, name) in TOPICS {
            story.add_note(topic, text(name).unwrap_or_default());
        }
        story
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cancel, Limits, containers::convert::Note};

    #[test]
    fn streams_have_names() {
        let list = |name: &[u8], content: &[u8]| {
            let size = (name.len() + content.len()) as u32;
            [&b"LIST"[..], &size.to_le_bytes(), name, content].concat()
        };
        let name = [&b"strn"[..], &7_u32.to_le_bytes(), b"Polski\0\0"].concat();
        let streams = [list(b"strl", &[]), list(b"strl", &name)].concat();
        let file = list(b"hdrl", &streams);
        let mut demuxer = AviDemuxer::empty(&file, Limits::default(), &Cancel::default());
        demuxer.header = Chunk::read(&file, 0).unwrap();
        let names = [0, 1, 2].map(|track| demuxer.label_of(track).name);
        assert_eq!(names, ["", "Polski", ""]);
    }

    #[test]
    fn texts_come_from_the_list() {
        let file = b"RIFF\x34\0\0\0AVI LIST\x28\0\0\0INFOINAM\x04\0\0\0abc\0ICMT\x05\0\0\0caf\xE9\0\0ISFT\x02\0\0\0x\0";
        let demuxer = AviDemuxer::empty(file, Limits::default(), &Cancel::default());
        let story = demuxer.own_story();
        assert_eq!(story.title, "abc");
        let expected = Note {
            topic: Topic::Comment,
            text: "café".to_owned(),
        };
        assert_eq!(story.notes, [expected]);
    }
}
