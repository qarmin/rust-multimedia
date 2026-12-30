//! A new file described as pieces of the old one with new bytes in between, so that nothing is copied before writing.

use std::{
    borrow::Cow,
    io::{self, Write},
    ops::Range,
    path::PathBuf,
    sync::Arc,
};
#[cfg(feature = "convert")]
use std::{
    path::Path,
    sync::{Mutex, PoisonError},
};

use crate::{
    control::{Control, Meter, Stage, Unit},
    error::{Error, Result},
    new_file::{Existing, NewFile},
};

/// Bytes between two questions whether to stop.
const WRITTEN_AT_ONCE: usize = 4 << 20;

#[derive(Debug, Clone)]
enum Piece<'a> {
    Input(Range<usize>),
    /// A part of another file.
    Foreign(&'a [u8]),
    New(Vec<u8>),
    #[cfg(feature = "convert")]
    Spilled(Arc<Spill>, Range<u64>),
}

impl Piece<'_> {
    #[cfg(feature = "repair")]
    fn len(&self) -> u64 {
        match self {
            Self::Input(range) => range.len() as u64,
            Self::Foreign(data) => data.len() as u64,
            Self::New(data) => data.len() as u64,
            #[cfg(feature = "convert")]
            Self::Spilled(_, range) => range.end - range.start,
        }
    }
}

/// New bytes that wait in a file until those in front of them are known.
#[cfg(feature = "convert")]
#[derive(Debug)]
pub(crate) struct Spill {
    /// With its length. It never gets a name of its own, so it is gone with this.
    file: Mutex<(NewFile, u64)>,
}

#[cfg(feature = "convert")]
impl Spill {
    /// A file beside this one.
    pub(crate) fn beside(target: &Path) -> Result<Arc<Self>> {
        let file = NewFile::create(target, Existing::Replace)?;
        Ok(Arc::new(Self {
            file: Mutex::new((file, 0)),
        }))
    }

    fn add(&self, bytes: &[u8]) -> Result<Range<u64>> {
        let mut locked = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        let (file, length) = &mut *locked;
        file.write_all(bytes).map_err(|error| file.error(error))?;
        let start = *length;
        *length += bytes.len() as u64;
        Ok(start..*length)
    }

    fn read(&self, range: Range<u64>) -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; (range.end - range.start) as usize];
        let mut locked = self.file.lock().unwrap_or_else(PoisonError::into_inner);
        locked.0.read_at(range.start, &mut bytes)?;
        Ok(bytes)
    }
}

/// Moves new data of a file out of the memory whenever there is much of it.
#[cfg(feature = "convert")]
#[derive(Debug, Default)]
pub(crate) struct Room {
    /// Bytes in memory.
    held: usize,
    /// Where files for more than that may lie; without a place everything stays.
    place: Option<PathBuf>,
    spill: Option<Arc<Spill>>,
}

#[cfg(feature = "convert")]
impl Room {
    pub(crate) fn new(place: Option<PathBuf>) -> Self {
        Self {
            place,
            ..Self::default()
        }
    }

    /// Counts new data; what it returns is where to put all that is finished.
    pub(crate) fn hold(&mut self, bytes: usize) -> Result<Option<&Arc<Spill>>> {
        const MOST_BYTES: usize = 32 << 20;
        self.held += bytes;
        let Some(place) = self.place.as_ref().filter(|_| self.held > MOST_BYTES) else {
            return Ok(None);
        };
        self.held = 0;
        if self.spill.is_none() {
            self.spill = Some(Spill::beside(place)?);
        }
        Ok(self.spill.as_ref())
    }
}

#[derive(Debug, Clone)]
pub struct Output<'a> {
    input: &'a [u8],
    pieces: Vec<Piece<'a>>,
    length: u64,
}

impl<'a> Output<'a> {
    pub(crate) const fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            pieces: Vec::new(),
            length: 0,
        }
    }

    pub(crate) const fn input(&self) -> &'a [u8] {
        self.input
    }

    /// Length of the new file in bytes.
    pub const fn len(&self) -> u64 {
        self.length
    }

    pub const fn is_empty(&self) -> bool {
        self.length == 0
    }

    /// Adds a part of the old file, cut at its end.
    pub(crate) fn copy(&mut self, range: Range<usize>) {
        let end = range.end.min(self.input.len());
        let range = range.start.min(end)..end;
        self.length += range.len() as u64;
        match self.pieces.last_mut() {
            Some(Piece::Input(last)) if last.end == range.start => last.end = range.end,
            _ => self.pieces.push(Piece::Input(range)),
        }
    }

    /// Adds data of a packet, without a copy when it lies in a file.
    pub(crate) fn add(&mut self, data: Cow<'a, [u8]>) {
        match data {
            Cow::Borrowed(data) => {
                let start = data.as_ptr().addr().wrapping_sub(self.input.as_ptr().addr());
                if start <= self.input.len() && data.len() <= self.input.len() - start {
                    self.copy(start..start + data.len());
                } else {
                    self.length += data.len() as u64;
                    self.pieces.push(Piece::Foreign(data));
                }
            }
            Cow::Owned(data) => self.push(&data),
        }
    }

    pub(crate) fn push(&mut self, bytes: &[u8]) {
        self.length += bytes.len() as u64;
        match self.pieces.last_mut() {
            Some(Piece::New(last)) => last.extend_from_slice(bytes),
            _ => self.pieces.push(Piece::New(bytes.to_vec())),
        }
    }

    /// The same file without a loan of anything but the old file, which `input` is.
    #[cfg(feature = "repair")]
    pub(crate) fn with_input(self, input: &[u8]) -> Output<'_> {
        let pieces = self.pieces.into_iter().map(|piece| match piece {
            Piece::Input(range) => Piece::Input(range),
            Piece::Foreign(data) => Piece::New(data.to_vec()),
            Piece::New(data) => Piece::New(data),
            #[cfg(feature = "convert")]
            Piece::Spilled(spill, range) => Piece::Spilled(spill, range),
        });
        Output {
            input,
            pieces: pieces.collect(),
            length: self.length,
        }
    }

    /// The same file when the old one consists of these parts of `input`.
    #[cfg(feature = "repair")]
    pub(crate) fn with_parts<'b>(self, input: &'b [u8], parts: &[Range<usize>]) -> Output<'b> {
        let ends: Vec<usize> = parts
            .iter()
            .scan(0, |end, part| {
                *end += part.len();
                Some(*end)
            })
            .collect();
        let mut output = Output::new(input);
        for piece in self.with_input(input).pieces {
            let Piece::Input(mut range) = piece else {
                output.length += piece.len();
                output.pieces.push(piece);
                continue;
            };
            let first = ends.partition_point(|&end| end <= range.start);
            for (part, &end) in parts.iter().zip(&ends).skip(first) {
                if range.is_empty() {
                    break;
                }
                let start = part.end - (end - range.start);
                let length = range.len().min(end - range.start);
                output.copy(start..start + length);
                range.start += length;
            }
        }
        output
    }

    pub(crate) fn append(&mut self, other: Self) {
        self.length += other.length;
        self.pieces.extend(other.pieces);
    }

    /// Moves new bytes out of the memory.
    #[cfg(feature = "convert")]
    pub(crate) fn spill(&mut self, spill: &Arc<Spill>) -> Result<()> {
        /// Less would hardly make room.
        const LEAST: usize = 256;
        for piece in &mut self.pieces {
            if let Piece::New(bytes) = piece
                && bytes.len() >= LEAST
            {
                let range = spill.add(bytes)?;
                *piece = Piece::Spilled(Arc::clone(spill), range);
            }
        }
        Ok(())
    }

    /// Hands out all bytes in order, not too many at once.
    fn visit<E>(
        &self,
        #[cfg_attr(not(feature = "convert"), expect(unused, reason = "nothing has to be read"))] failed: impl Fn(
            io::Error,
        )
            -> E,
        mut take: impl FnMut(&[u8]) -> Result<(), E>,
    ) -> Result<(), E> {
        for piece in &self.pieces {
            let bytes = match piece {
                Piece::Input(range) => self.input.get(range.clone()).unwrap_or_default(),
                Piece::Foreign(data) => data,
                Piece::New(bytes) => bytes,
                #[cfg(feature = "convert")]
                Piece::Spilled(spill, range) => {
                    for start in range.clone().step_by(WRITTEN_AT_ONCE) {
                        let end = range.end.min(start + WRITTEN_AT_ONCE as u64);
                        take(&spill.read(start..end).map_err(&failed)?)?;
                    }
                    continue;
                }
            };
            bytes.chunks(WRITTEN_AT_ONCE).try_for_each(&mut take)?;
        }
        Ok(())
    }

    /// Writes the file under this name. When it fails or is stopped, nothing is left of it.
    pub fn save(&self, target: impl Into<PathBuf>, existing: Existing, control: &Control) -> Result<()> {
        let mut file = NewFile::create(target, existing)?;
        let meter = control.stage(Stage::Writing, Unit::Bytes, self.length, 1.0);
        self.write_into(&mut file, &meter)?;
        file.commit()
    }

    pub(crate) fn write_into(&self, file: &mut NewFile, meter: &Meter) -> Result<()> {
        let target = file.target().to_owned();
        let failed = |source| Error::Write {
            path: target.clone(),
            source: Arc::new(source),
        };
        self.visit(failed, |bytes| {
            meter.check()?;
            file.write_all(bytes).map_err(|error| file.error(error))?;
            meter.add(bytes.len() as u64);
            Ok(())
        })
    }

    pub fn write_to(&self, writer: &mut impl Write) -> io::Result<()> {
        self.visit(|error| error, |bytes| writer.write_all(bytes))
    }

    /// The new file in memory, borrowed when it is a part of the old one.
    pub fn to_bytes(&self) -> Cow<'a, [u8]> {
        if let [Piece::Input(range)] = self.pieces.as_slice() {
            return Cow::Borrowed(self.input.get(range.clone()).unwrap_or_default());
        }
        let mut all = Vec::new();
        let written = self.write_to(&mut all);
        debug_assert!(written.is_ok(), "only files being written lie elsewhere than in memory");
        Cow::Owned(all)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn neighbouring_parts_join() {
        let mut output = Output::new(b"0123456789");
        output.copy(2..4);
        output.copy(4..6);
        assert!(matches!(output.to_bytes(), Cow::Borrowed(b"2345")));
        output.push(b"ab");
        output.push(b"c");
        output.copy(8..100);
        assert_eq!(output.pieces.len(), 3);
        assert_eq!(output.len(), 9);
        let mut written = Vec::new();
        output.write_to(&mut written).unwrap();
        assert_eq!(written, b"2345abc89");
        assert_eq!(output.to_bytes(), &written[..]);
    }

    #[cfg(feature = "repair")]
    #[test]
    fn parts_of_a_file_are_found_in_it() {
        let mut output = Output::new(b"abcdefgh");
        output.push(b"<");
        output.copy(1..6);
        output.push(b">");
        output.copy(6..8);
        let output = output.with_parts(b"-abc--d-efgh-", &[1..4, 6..7, 8..12]);
        assert_eq!(output.to_bytes(), &b"<bcdef>gh"[..]);
        assert_eq!(output.len(), 9);
    }

    #[cfg(feature = "convert")]
    #[test]
    fn spilled_bytes_come_back_in_their_order() {
        let folder = std::env::temp_dir().join(format!("vidia-spill-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let spill = Spill::beside(&folder.join("new.bin")).unwrap();
        let mut output = Output::new(b"0123456789");
        let mut wanted = Vec::new();
        for round in 0..3 {
            let long = vec![round; WRITTEN_AT_ONCE + 5];
            output.push(&long);
            output.copy(2..4);
            output.push(b"short");
            wanted.extend([&long[..], b"23short"].concat());
            output.spill(&spill).unwrap();
        }
        assert_eq!(output.len(), wanted.len() as u64);
        assert!(
            output
                .pieces
                .iter()
                .filter(|piece| matches!(piece, Piece::Spilled(..)))
                .count()
                >= 3
        );
        assert!(output.to_bytes() == wanted);
        assert!(output.to_bytes() == wanted);
        drop((output, spill));
        assert_eq!(std::fs::read_dir(&folder).unwrap().count(), 0);
        std::fs::remove_dir_all(&folder).unwrap();
    }
}
