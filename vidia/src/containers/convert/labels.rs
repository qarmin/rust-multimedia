//! What people read about a file: languages and names of tracks, the title and chapters.

use crate::containers::rewrite::Changes;

/// Three letters of ISO 639-2.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::containers) struct Language([u8; 3]);

impl Default for Language {
    fn default() -> Self {
        Self::UNKNOWN
    }
}

impl Language {
    pub(in crate::containers) const UNKNOWN: Self = Self(*b"und");
    /// What Matroska means when it says nothing, RFC 9559 section 5.1.4.1.19.
    pub(in crate::containers) const ENGLISH: Self = Self(*b"eng");
    /// The letters lie from here on in five bits.
    const BEFORE_FIRST: u8 = b'a' - 1;
    /// Languages with two codes: the one for libraries, which Matroska uses, and the one from their own name.
    const TWO_CODES: [([u8; 3], [u8; 3]); 20] = [
        (*b"alb", *b"sqi"),
        (*b"arm", *b"hye"),
        (*b"baq", *b"eus"),
        (*b"bur", *b"mya"),
        (*b"chi", *b"zho"),
        (*b"cze", *b"ces"),
        (*b"dut", *b"nld"),
        (*b"fre", *b"fra"),
        (*b"geo", *b"kat"),
        (*b"ger", *b"deu"),
        (*b"gre", *b"ell"),
        (*b"ice", *b"isl"),
        (*b"mac", *b"mkd"),
        (*b"mao", *b"mri"),
        (*b"may", *b"msa"),
        (*b"per", *b"fas"),
        (*b"rum", *b"ron"),
        (*b"slo", *b"slk"),
        (*b"tib", *b"bod"),
        (*b"wel", *b"cym"),
    ];

    /// `None` for anything but three letters.
    pub(in crate::containers) fn new(code: &[u8]) -> Option<Self> {
        let code = *code.first_chunk::<3>().filter(|_| code.len() == 3)?;
        code.iter().all(u8::is_ascii_lowercase).then_some(Self(code))
    }

    /// A name as in RFC 1766, `en-us` or the like, whose first part has two letters of ISO 639-1 or three.
    #[cfg(feature = "asf")]
    pub(in crate::containers) fn of_tag(tag: &str) -> Option<Self> {
        const OF_TWO_LETTERS: [([u8; 2], [u8; 3]); 38] = [
            (*b"ar", *b"ara"),
            (*b"bg", *b"bul"),
            (*b"ca", *b"cat"),
            (*b"cs", *b"ces"),
            (*b"da", *b"dan"),
            (*b"de", *b"deu"),
            (*b"el", *b"ell"),
            (*b"en", *b"eng"),
            (*b"es", *b"spa"),
            (*b"et", *b"est"),
            (*b"fi", *b"fin"),
            (*b"fr", *b"fra"),
            (*b"he", *b"heb"),
            (*b"hi", *b"hin"),
            (*b"hr", *b"hrv"),
            (*b"hu", *b"hun"),
            (*b"id", *b"ind"),
            (*b"it", *b"ita"),
            (*b"ja", *b"jpn"),
            (*b"ko", *b"kor"),
            (*b"lt", *b"lit"),
            (*b"lv", *b"lav"),
            (*b"nb", *b"nob"),
            (*b"nl", *b"nld"),
            (*b"no", *b"nor"),
            (*b"pl", *b"pol"),
            (*b"pt", *b"por"),
            (*b"ro", *b"ron"),
            (*b"ru", *b"rus"),
            (*b"sk", *b"slk"),
            (*b"sl", *b"slv"),
            (*b"sr", *b"srp"),
            (*b"sv", *b"swe"),
            (*b"th", *b"tha"),
            (*b"tr", *b"tur"),
            (*b"uk", *b"ukr"),
            (*b"vi", *b"vie"),
            (*b"zh", *b"zho"),
        ];
        let name = tag.split('-').next()?.to_ascii_lowercase();
        let known = OF_TWO_LETTERS.iter().find(|(short, _)| *short == *name.as_bytes());
        known.map_or_else(|| Self::new(name.as_bytes()), |&(_, code)| Some(Self(code)))
    }

    /// As the header of the media in MP4 has it, ISO/IEC 14496-12 section 8.4.2, or as a number of the Macintosh in the
    /// `QuickTime` File Format. Number 0 is English there, but many files have it without meaning it.
    pub(in crate::containers) fn unpack(packed: u16) -> Option<Self> {
        const OF_MACINTOSH: [&[u8; 3]; 28] = [
            b"fra", b"deu", b"ita", b"nld", b"swe", b"spa", b"dan", b"por", b"nor", b"heb", b"jpn", b"ara", b"fin",
            b"ell", b"isl", b"mlt", b"tur", b"hrv", b"zho", b"urd", b"hin", b"tha", b"kor", b"lit", b"pol", b"hun",
            b"est", b"lav",
        ];
        let number = usize::from(packed).checked_sub(1);
        if let Some(code) = number.and_then(|number| OF_MACINTOSH.get(number)) {
            return Some(Self(**code));
        }
        let letter = |shift: u16| (packed >> shift & 0x1F) as u8 + Self::BEFORE_FIRST;
        Self::new(&[letter(10), letter(5), letter(0)])
    }

    pub(in crate::containers) fn packed(self) -> u16 {
        let Self(code) = self.by_own_name();
        code.iter()
            .fold(0, |packed, letter| packed << 5 | u16::from(letter - Self::BEFORE_FIRST))
    }

    /// The code that MP4 wants.
    fn by_own_name(self) -> Self {
        let found = Self::TWO_CODES.iter().find(|(library, _)| *library == self.0);
        found.map_or(self, |(_, own)| Self(*own))
    }

    /// The code that Matroska wants.
    pub(in crate::containers) fn of_libraries(self) -> [u8; 3] {
        let found = Self::TWO_CODES.iter().find(|(_, own)| *own == self.0);
        found.map_or(self.0, |(library, _)| *library)
    }
}

/// What a track says about itself.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Label {
    pub(in crate::containers) language: Language,
    /// Empty when it has none.
    pub(in crate::containers) name: String,
}

impl Label {
    /// The code of the language as MP4 has it, and the name.
    pub(crate) fn into_texts(self) -> (Option<String>, String) {
        let is_known = self.language != Language::UNKNOWN;
        let Language(code) = self.language.by_own_name();
        let code = is_known.then(|| code.map(char::from).iter().collect());
        (code, self.name)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Chapter {
    /// Seconds.
    pub(in crate::containers) start: f64,
    /// `None` when it lasts until the next one.
    pub(in crate::containers) end: Option<f64>,
    pub(in crate::containers) title: String,
}

/// What a line about the whole file tells, as far as both Matroska and MP4 have a name for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::containers) enum Topic {
    Artist,
    Composer,
    Genre,
    Date,
    Comment,
    Description,
    Synopsis,
    Copyright,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::containers) struct Note {
    pub(in crate::containers) topic: Topic,
    pub(in crate::containers) text: String,
}

/// What a file says about all of its tracks.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Story {
    /// Empty when it has none.
    pub(in crate::containers) title: String,
    /// At most one of each topic, none of them empty.
    pub(in crate::containers) notes: Vec<Note>,
    /// By their start.
    pub(in crate::containers) chapters: Vec<Chapter>,
}

/// Text of a container that does not say how it is encoded, up to the first zero byte.
pub(in crate::containers) fn guessed_text(bytes: &[u8]) -> String {
    let bytes = bytes.split(|&byte| byte == 0).next().unwrap_or_default();
    // the first 256 characters of Unicode are those of Latin-1
    let latin = || bytes.iter().copied().map(char::from).collect::<String>();
    let text = str::from_utf8(bytes).map_or_else(|_| latin(), str::to_owned);
    text.trim().to_owned()
}

impl Story {
    /// The first text of a topic counts.
    pub(in crate::containers) fn add_note(&mut self, topic: Topic, text: String) {
        if !text.is_empty() && self.notes.iter().all(|note| note.topic != topic) {
            self.notes.push(Note { topic, text });
        }
    }

    /// The chapters at their times in the new file, without those that are cut away.
    pub(in crate::containers) fn moved(&self, changes: &Changes) -> Self {
        let next = self.chapters.iter().skip(1).map(|next| Some(next.start)).chain([None]);
        let chapters = self.chapters.iter().zip(next).filter_map(|(chapter, next)| {
            let end = chapter.end.or(next).filter(|&end| end > chapter.start);
            let place = changes.place(&(chapter.start..end.unwrap_or(f64::MAX)))?;
            Some(Chapter {
                start: place.start,
                end: chapter.end.map(|_| place.end),
                title: chapter.title.clone(),
            })
        });
        Self {
            title: self.title.clone(),
            notes: self.notes.clone(),
            chapters: chapters.collect(),
        }
    }

    /// Adds the chapters of a file that comes behind others, at so many seconds of the new one. `own` is what happens to it
    /// before that.
    pub(crate) fn add_chapters(&self, all: &mut Vec<Chapter>, own: &Changes, start: f64) {
        /// Seconds by which containers round.
        const TOLERANCE: f64 = 0.002;
        for (index, chapter) in self.moved(own).chapters.into_iter().enumerate() {
            let end = chapter.end.map(|end| end + start);
            // a file that was split has the chapter around the cut in both pieces
            if let Some(last) = all.last_mut()
                && index == 0
                && chapter.start < TOLERANCE
                && last.title == chapter.title
            {
                last.end = end;
                continue;
            }
            all.push(Chapter {
                start: chapter.start + start,
                end,
                title: chapter.title,
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::rewrite::Part;

    #[test]
    fn languages_have_the_code_of_their_container() {
        let german = Language::new(b"ger").unwrap();
        assert_eq!(Language::unpack(german.packed()), Language::new(b"deu"));
        assert_eq!(Language::new(b"deu").unwrap().of_libraries(), *b"ger");
        assert_eq!(Language::UNKNOWN.packed(), 0x55C4);
        let label = Label {
            language: german,
            name: "a".to_owned(),
        };
        assert_eq!(label.into_texts(), (Some("deu".to_owned()), "a".to_owned()));
        assert_eq!(Label::default().into_texts(), (None, String::new()));
        assert_eq!(Language::new(b"pol").unwrap().of_libraries(), *b"pol");
        assert_eq!(
            (Language::unpack(0), Language::unpack(25)),
            (None, Language::new(b"pol"))
        );
        assert_eq!((Language::new(b"en"), Language::new(b"en-US")), (None, None));
    }

    #[cfg(feature = "asf")]
    #[test]
    fn tags_name_languages() {
        let of_tag = |tag: &str| Language::of_tag(tag).map(Language::of_libraries);
        assert_eq!(
            ["en-us", "PL", "deu"].map(of_tag),
            [Some(*b"eng"), Some(*b"pol"), Some(*b"ger")]
        );
        assert_eq!(["", "x-klingon", "qq", "ż"].map(of_tag), [None; 4]);
    }

    #[test]
    fn texts_are_utf8_or_latin() {
        assert_eq!(guessed_text("Ćma\0rest".as_bytes()), "Ćma");
        assert_eq!(guessed_text(b"caf\xE9 "), "café");
        assert_eq!(guessed_text(b""), "");
    }

    #[test]
    fn first_text_of_a_topic_counts() {
        let mut story = Story::default();
        for text in ["", "a", "b"] {
            story.add_note(Topic::Artist, text.to_owned());
        }
        assert_eq!(
            story.notes,
            [Note {
                topic: Topic::Artist,
                text: "a".to_owned()
            }]
        );
    }

    #[test]
    fn chapters_move_with_the_pictures() {
        let chapter = |start, title: &str| Chapter {
            start,
            end: None,
            title: title.to_owned(),
        };
        let story = Story {
            title: String::new(),
            notes: vec![Note {
                topic: Topic::Artist,
                text: "x".to_owned(),
            }],
            chapters: vec![chapter(0.0, "a"), chapter(10.0, "b"), chapter(20.0, "c")],
        };
        let changes = Changes {
            parts: vec![Part {
                old: 12.0..30.0,
                start: 0.0,
            }],
            ..Changes::default()
        };
        assert_eq!(story.moved(&changes).chapters, [chapter(0.0, "b"), chapter(8.0, "c")]);
        assert_eq!(story.moved(&Changes::default()), story);
        let mut all = Vec::new();
        story.moved(&changes).add_chapters(&mut all, &Changes::default(), 0.0);
        let mut next = story;
        "c".clone_into(&mut next.chapters[0].title);
        next.add_chapters(&mut all, &Changes::default(), 18.0);
        let expected = [
            chapter(0.0, "b"),
            chapter(8.0, "c"),
            chapter(28.0, "b"),
            chapter(38.0, "c"),
        ];
        assert_eq!(all, expected);
    }
}
