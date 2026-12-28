//! MP4 from a source that only goes forward: the description has to stand in front of the sound, and fragments are read when their turn comes.

use alloc::vec::Vec;

use super::{
    Mp4Demuxer,
    boxes::{self, BoxPlace},
    fragments::{self, Defaults},
};
use crate::{
    error::{Error, ErrorKind, Result},
    input::Input,
    problem::Problem,
};

/// Boxes in front of the sound; whole files have less than ten.
const MOST_BOXES: usize = 1 << 12;
/// A shorter rest is padding.
const LEAST_BYTES: usize = 8;

/// The fragments that were not read yet.
#[derive(Debug)]
pub(super) struct Flow {
    /// Place of the next box.
    next: u64,
    /// Body of the box with sound that was passed last.
    media: Option<u64>,
    /// How far everything was moved by bytes that are missing.
    moved: i64,
    defaults: Vec<Defaults>,
    /// Numbers of the tracks in the order of the streams.
    numbers: Vec<u32>,
}

/// The next box, `None` behind the last one that makes sense.
fn next_box(input: &mut Input<'_>, place: u64) -> Result<Option<BoxPlace>> {
    if place == u64::MAX || input.up_to(place, LEAST_BYTES)?.len() < LEAST_BYTES {
        return Ok(None);
    }
    let end = input.size();
    match boxes::first(input, place..end) {
        Err(error) if error.is_damage() => Ok(None),
        result => result,
    }
}

/// The boxes up to the first one with sound, and its place.
pub(super) fn boxes_before_sound(input: &mut Input<'_>, start: u64) -> Result<(Vec<BoxPlace>, u64)> {
    let mut parts: Vec<BoxPlace> = Vec::new();
    let mut place = start;
    while parts.len() < MOST_BOXES
        && let Some(part) = next_box(input, place)?
    {
        let has_movie = parts.iter().any(|part| part.kind == *b"moov");
        let is_unnamed = has_movie && !part.is_known() && boxes::is_fragment(input, &part)?;
        if matches!(&part.kind, b"mdat" | b"moof") || is_unnamed {
            if !has_movie {
                return Err(Error::unsupported(
                    "MP4 whose description stands behind the sound, from a stream whose end is not known",
                ));
            }
            break;
        }
        place = part.body.end;
        parts.push(part);
    }
    Ok((parts, place))
}

impl Flow {
    /// `None` when the file has no fragments, so that its tables are complete.
    pub(super) fn new(input: &mut Input<'_>, movie: &BoxPlace, next: u64, numbers: Vec<u32>) -> Result<Option<Self>> {
        if boxes::find(input, &movie.body, &[*b"mvex"])?.is_none() {
            return Ok(None);
        }
        Ok(Some(Self {
            next,
            media: None,
            moved: 0,
            defaults: fragments::defaults_of(input, &movie.body)?,
            numbers,
        }))
    }

    /// The description of the next fragment, and the place of the box in front of it that is not where it should be.
    fn next_fragment(&mut self, input: &mut Input<'_>) -> Result<(Option<BoxPlace>, Option<u64>)> {
        let mut broken = None;
        loop {
            let is_there = input.up_to(self.next, LEAST_BYTES)?.len() == LEAST_BYTES;
            let size = input.size();
            let next = match boxes::first(input, self.next..size) {
                Err(error) if error.is_damage() => None,
                next => next?,
            };
            if !is_there && self.next <= size {
                return Ok((None, broken));
            }
            let media = self.media.take();
            if !next.as_ref().is_some_and(BoxPlace::is_known) {
                let until = next.as_ref().map_or(size, |next| next.body.end);
                if let Some(found) = search_behind(input, media, self.next, until)? {
                    broken.get_or_insert(self.next);
                    self.moved = self
                        .moved
                        .saturating_add(found.cast_signed().saturating_sub(self.next.cast_signed()));
                    self.next = found;
                    continue;
                }
            }
            let Some(mut next) = next else {
                return Ok((None, broken));
            };
            next.moved = self.moved;
            self.next = next.body.end;
            if next.kind == *b"mdat" {
                self.media = Some(next.body.start);
            } else if next.kind == *b"moof" {
                return Ok((Some(next), broken));
            } else if !next.is_known() && boxes::is_fragment(input, &next)? {
                broken.get_or_insert(next.start);
                return Ok((Some(next), broken));
            }
        }
    }
}

/// The next fragment, in the last box with sound when the stream can still go back there, because bytes may be missing in it.
fn search_behind(input: &mut Input<'_>, media: Option<u64>, place: u64, until: u64) -> Result<Option<u64>> {
    if let Some(media) = media {
        match boxes::search_fragment(input, media..until.max(media)) {
            Err(error) if error.kind() == ErrorKind::Unsupported => {}
            found => return found,
        }
    }
    boxes::search_fragment(input, place..until.max(place))
}

impl Mp4Demuxer<'_> {
    /// Adds the next fragment to the tables, `false` when there is none.
    pub(super) fn read_fragment(&mut self) -> Result<bool> {
        // It is only put back when more may follow.
        let Some(mut flow) = self.flow.take() else {
            return Ok(false);
        };
        let (part, broken) = flow.next_fragment(&mut self.input)?;
        if let Some(place) = broken {
            let error = Error::damaged("no box of MP4 where one should be", place);
            self.problems.push(Problem::of_container(&error));
        }
        let Some(part) = part else {
            return Ok(false);
        };
        let tables = self.streams.iter_mut().map(|stream| &mut stream.table);
        let mut tables: Vec<_> = flow.numbers.iter().copied().zip(tables).collect();
        match fragments::read_one(&mut self.input, &part, &flow.defaults, &mut tables) {
            Err(error) if error.is_damage() => self.problems.push(Problem::of_container(&error)),
            read => {
                read?;
                if let Some(error) = fragments::cut_off(&self.input, &part) {
                    self.problems.push(Problem::of_container(&error));
                }
            }
        }
        for stream in &mut self.streams {
            stream.cursor = stream.table.at(stream.cursor.sample);
            if stream.cursor.sample == 0 {
                let silence = stream.table.start().saturating_sub(stream.start).max(0);
                stream.start = stream.start.saturating_add(silence);
                stream.played = stream.played.saturating_sub(silence);
            }
        }
        self.flow = Some(flow);
        Ok(true)
    }

    fn is_used_up(&self) -> bool {
        let mut streams = self.streams.iter();
        streams.all(|stream| stream.cursor.sample >= stream.table.samples())
    }

    /// Reads fragments until a stream has something to play, `false` at the end.
    pub(super) fn fill(&mut self) -> Result<bool> {
        while self.is_used_up() {
            if !self.read_fragment()? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
