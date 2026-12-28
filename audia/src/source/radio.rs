use std::{
    fmt,
    io::{self, ErrorKind, Read},
};

const TITLE: &str = "StreamTitle";
const URL: &str = "StreamUrl";
const BEFORE_VALUE: &str = "='";
const BEHIND_VALUE: &str = "';";
/// The length of a text is told in units of so many bytes, the rest is filled up with zeros.
const LENGTH_UNIT: usize = 16;

/// What a radio station plays, from the bytes that it puts between those of the sound.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct RadioText {
    /// Mostly the artist and the title with a hyphen between them. `None` when it is empty.
    pub title: Option<String>,
    /// A page or a picture that belongs to it.
    pub url: Option<String>,
}

impl RadioText {
    fn parse(bytes: &[u8]) -> Self {
        let len = bytes.iter().rposition(|&byte| byte != 0).map_or(0, |last| last + 1);
        let bytes = bytes.get(..len).unwrap_or(bytes);
        // Nothing tells the encoding, and old programs send Latin-1.
        let text =
            str::from_utf8(bytes).map_or_else(|_| bytes.iter().copied().map(char::from).collect(), ToOwned::to_owned);
        Self {
            title: value_of(&text, TITLE),
            url: value_of(&text, URL),
        }
    }
}

fn value_of(text: &str, name: &str) -> Option<String> {
    let (_, rest) = text.split_once(&format!("{name}{BEFORE_VALUE}"))?;
    // Values may hold the marks of their end, because nothing hides them.
    let end = rest
        .match_indices(BEHIND_VALUE)
        .find(|&(place, mark)| rest.get(place + mark.len()..).is_none_or(is_end_or_field))
        .map(|(place, _)| place);
    let value = end
        .and_then(|end| rest.get(..end))
        .unwrap_or_else(|| rest.trim_end_matches([';', '\'']))
        .trim();
    (!value.is_empty()).then(|| value.to_owned())
}

/// Whether nothing or another field follows.
fn is_end_or_field(rest: &str) -> bool {
    let rest = rest.trim_start();
    rest.is_empty()
        || rest
            .split_once(BEFORE_VALUE)
            .is_some_and(|(name, _)| !name.is_empty() && name.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

#[derive(Debug)]
enum Place {
    /// So many bytes of sound come before the next text.
    Sound(usize),
    Length,
    /// The part of a text that was read, and its whole length.
    Text(Vec<u8>, usize),
}

/// Takes the texts of internet radio out of the bytes of its sound, to be read by a [`crate::StreamSource`].
///
/// A station (`SHOUTcast`, Icecast) only sends them when the request had the header `Icy-MetaData: 1`, and tells the bytes of sound between two of them in the header `icy-metaint` of its answer. The application makes the request, this only reads the body. Ogg has its titles in its own tags and needs none of this.
///
/// ```
/// use audia::{RadioReader, StreamSource};
///
/// # let body: &[u8] = b"abcd\x02StreamTitle='Someone - Something';";
/// # let interval = 4;
/// let sound = RadioReader::new(body, interval, |text| eprintln!("now: {:?}", text.title));
/// let source = StreamSource::new(sound);
/// # let _ = source;
/// ```
pub struct RadioReader<R, F> {
    inner: R,
    interval: usize,
    place: Place,
    on_text: F,
}

impl<R, F> fmt::Debug for RadioReader<R, F> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RadioReader")
            .field("interval", &self.interval)
            .field("place", &self.place)
            .finish_non_exhaustive()
    }
}

impl<R: Read, F: FnMut(RadioText)> RadioReader<R, F> {
    /// `interval` is the number in `icy-metaint`, 0 when the station sends no texts. `on_text` is called when a text was read, which is some seconds before its sound is heard.
    pub const fn new(inner: R, interval: usize, on_text: F) -> Self {
        Self {
            inner,
            interval,
            place: Place::Sound(interval),
            on_text,
        }
    }

    /// Goes on to the next sound, false at the end of the stream. After an error it can be called again.
    fn pass_text(&mut self) -> io::Result<bool> {
        loop {
            match &mut self.place {
                Place::Sound(0) => self.place = Place::Length,
                Place::Sound(_) => return Ok(true),
                Place::Length => {
                    let mut units = [0];
                    if self.inner.read(&mut units)? == 0 {
                        return Ok(false);
                    }
                    let [units] = units;
                    self.place = match usize::from(units) * LENGTH_UNIT {
                        0 => Place::Sound(self.interval),
                        len => Place::Text(Vec::with_capacity(len), len),
                    };
                }
                Place::Text(text, len) => {
                    let mut piece = [0; LENGTH_UNIT];
                    let wanted = (*len - text.len()).min(LENGTH_UNIT);
                    let read = self.inner.read(piece.get_mut(..wanted).unwrap_or_default())?;
                    if read == 0 {
                        return Ok(false);
                    }
                    text.extend(piece.iter().take(read.min(wanted)));
                    if text.len() == *len {
                        let text = RadioText::parse(text);
                        self.place = Place::Sound(self.interval);
                        (self.on_text)(text);
                    }
                }
            }
        }
    }
}

impl<R: Read, F: FnMut(RadioText)> Read for RadioReader<R, F> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.interval == 0 || out.is_empty() {
            return self.inner.read(out);
        }
        loop {
            match self.pass_text() {
                Ok(true) => break,
                Ok(false) => return Ok(0),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
        let Place::Sound(left) = &mut self.place else {
            return Ok(0);
        };
        let wanted = out.len().min(*left);
        let read = self.inner.read(out.get_mut(..wanted).unwrap_or_default())?.min(wanted);
        *left -= read;
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hands out few bytes at once and complains in between.
    struct Slow<'a>(&'a [u8], bool);

    impl Read for Slow<'_> {
        fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
            self.1 = !self.1;
            if self.1 {
                return Err(ErrorKind::Interrupted.into());
            }
            let len = self.0.len().min(out.len()).min(7);
            let (now, later) = self.0.split_at(len);
            out[..len].copy_from_slice(now);
            self.0 = later;
            Ok(len)
        }
    }

    fn body_with_texts(sound: &[u8], interval: usize, texts: &[&[u8]]) -> Vec<u8> {
        let mut body = Vec::new();
        for (number, piece) in sound.chunks(interval).enumerate() {
            body.extend(piece);
            if piece.len() == interval {
                let text = texts.get(number).copied().unwrap_or_default();
                let units = text.len().div_ceil(LENGTH_UNIT);
                body.push(units as u8);
                body.extend(text);
                body.resize(body.len() + units * LENGTH_UNIT - text.len(), 0);
            }
        }
        body
    }

    fn title_of(text: &[u8]) -> Option<String> {
        RadioText::parse(text).title
    }

    #[test]
    fn texts_are_taken_out_of_the_sound() {
        let sound: Vec<u8> = (0..1000_u32).map(|value| (value % 251) as u8).collect();
        let texts: [&[u8]; 3] = [
            b"StreamTitle='One - First';StreamUrl='http://a.example/';",
            b"",
            b"StreamTitle='';",
        ];
        let body = body_with_texts(&sound, 100, &texts);
        let mut found = Vec::new();
        let mut read = Vec::new();
        RadioReader::new(Slow(&body, false), 100, |text| found.push(text))
            .read_to_end(&mut read)
            .unwrap();
        assert_eq!(read, sound);
        let first = RadioText {
            title: Some("One - First".to_owned()),
            url: Some("http://a.example/".to_owned()),
        };
        assert_eq!(found, [first, RadioText::default()]);
    }

    #[test]
    fn a_stream_may_end_anywhere() {
        let body = body_with_texts(&[1; 30], 10, &[b"StreamTitle='One';"]);
        for len in 0..body.len() {
            let mut read = Vec::new();
            RadioReader::new(&body[..len], 10, |_| {})
                .read_to_end(&mut read)
                .unwrap();
            assert!(read.len() <= 30 && read.iter().all(|&byte| byte == 1), "{len}");
        }
    }

    #[test]
    fn without_texts_everything_is_sound() {
        let mut read = Vec::new();
        RadioReader::new(&[1, 2, 3][..], 0, |_| panic!("no text"))
            .read_to_end(&mut read)
            .unwrap();
        assert_eq!(read, [1, 2, 3]);
    }

    #[test]
    fn titles_may_hold_marks_and_old_letters() {
        assert_eq!(
            title_of(b"StreamTitle='Don't Stop';\0\0").as_deref(),
            Some("Don't Stop")
        );
        assert_eq!(
            title_of(b"StreamTitle='The '80s'; again';StreamUrl='';").as_deref(),
            Some("The '80s'; again")
        );
        assert_eq!(title_of(b"StreamTitle='Caf\xe9';").as_deref(), Some("Caf\u{e9}"));
        assert_eq!(
            title_of("StreamTitle='\u{17b}ona';".as_bytes()).as_deref(),
            Some("\u{17b}ona")
        );
        assert_eq!(title_of(b"StreamTitle='cut off").as_deref(), Some("cut off"));
        assert_eq!(title_of(b"StreamTitle=''"), None);
        assert_eq!(title_of(b"\0\0"), None);
    }
}
