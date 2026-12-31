//! Correcting a movie box whose own fields are damaged: names and sizes of boxes, versions, handlers, names of codecs, counts and time
//! scales. Most of them follow from the rest of the box, so nothing is lost with them.
//!
//! A movie box in which all boxes follow each other and all needed ones are there is never touched. What is corrected is written into a new
//! movie box, which takes the place of the old one.

mod defaults;
mod entries;
mod names;
mod split;
mod tables;
mod times;

use std::borrow::Cow;

use names::{Level, fits, legal, needed};
use split::split;
#[cfg(feature = "check")]
pub(super) use tables::differs_in_a_byte;

#[cfg(feature = "repair")]
use super::boxes::HEADER;
use super::boxes::{FourCc, Mp4Box, be32, kind};

/// A movie box that takes the place of a damaged one.
#[derive(Debug, Clone)]
pub(crate) struct MendedMovie {
    /// With its header.
    #[cfg(feature = "repair")]
    bytes: Vec<u8>,
    /// Of the old one in the file.
    #[cfg(feature = "repair")]
    offset: u64,
    /// What was damaged.
    pub(super) damage: Vec<&'static str>,
}

#[cfg(feature = "repair")]
impl MendedMovie {
    pub(super) fn as_box(&self) -> Mp4Box<'_> {
        Mp4Box {
            kind: kind::MOOV,
            offset: self.offset,
            payload_offset: self.offset + HEADER as u64,
            payload: self.bytes.get(HEADER..).unwrap_or_default(),
            overruns: false,
        }
    }
}

/// Kinds of damage found on the way, each told once.
#[derive(Debug, Default)]
struct Damage(Vec<&'static str>);

impl Damage {
    fn note(&mut self, what: &'static str) {
        if !self.0.contains(&what) {
            self.0.push(what);
        }
    }
}

#[derive(Debug, Clone)]
struct Node<'a> {
    kind: FourCc,
    content: Content<'a>,
}

#[derive(Debug, Clone)]
enum Content<'a> {
    Bytes(Cow<'a, [u8]>),
    Boxes(Vec<Node<'a>>),
}

impl<'a> Node<'a> {
    fn leaf(kind: FourCc, bytes: impl Into<Cow<'a, [u8]>>) -> Self {
        Self {
            kind,
            content: Content::Bytes(bytes.into()),
        }
    }

    fn children(&self) -> &[Self] {
        match &self.content {
            Content::Boxes(children) => children,
            Content::Bytes(_) => &[],
        }
    }

    fn children_mut(&mut self) -> &mut [Self] {
        match &mut self.content {
            Content::Boxes(children) => children,
            Content::Bytes(_) => &mut [],
        }
    }

    fn child(&self, kind: FourCc) -> Option<&Self> {
        self.children().iter().find(|child| child.kind == kind)
    }

    fn child_mut(&mut self, kind: FourCc) -> Option<&mut Self> {
        self.children_mut().iter_mut().find(|child| child.kind == kind)
    }

    fn at(&self, path: &[FourCc]) -> Option<&Self> {
        path.iter().try_fold(self, |node, &kind| node.child(kind))
    }

    fn at_mut(&mut self, path: &[FourCc]) -> Option<&mut Self> {
        path.iter().try_fold(self, |node, &kind| node.child_mut(kind))
    }

    fn bytes(&self) -> &[u8] {
        match &self.content {
            Content::Bytes(bytes) => bytes,
            Content::Boxes(_) => &[],
        }
    }

    fn field(&self, at: usize) -> Option<u32> {
        be32(self.bytes(), at)
    }

    /// Nothing happens where the bytes would not fit.
    fn set(&mut self, at: usize, new: &[u8]) {
        if let Content::Bytes(bytes) = &mut self.content
            && let Some(place) = bytes.to_mut().get_mut(at..at + new.len())
        {
            place.copy_from_slice(new);
        }
    }

    fn put_in_front(&mut self, node: Self) {
        if let Content::Boxes(children) = &mut self.content {
            children.insert(0, node);
        }
    }

    fn write(&self, out: &mut Vec<u8>) {
        let start = out.len();
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&self.kind);
        match &self.content {
            Content::Bytes(bytes) => out.extend_from_slice(bytes),
            Content::Boxes(children) => children.iter().for_each(|child| child.write(out)),
        }
        let size = u32::try_from(out.len() - start).unwrap_or(0);
        if let Some(place) = out.get_mut(start..start + 4) {
            place.copy_from_slice(&size.to_be_bytes());
        }
    }
}

/// `None` when nothing is wrong, or nothing that could be corrected. `data` is the whole file.
pub(super) fn mend(data: &[u8], moov: &Mp4Box<'_>) -> Option<MendedMovie> {
    let mut damage = Damage::default();
    let start = usize::try_from(moov.payload_offset).ok()?;
    let behind = data.get(start..)?;
    let length = split::length_of_movie(behind, moov.payload.len());
    if length != moov.payload.len() {
        damage.note("moov box: a wrong size");
    } else if moov.overruns {
        return None;
    }
    let payload = behind
        .get(..length)
        .filter(|payload| u32::try_from(payload.len()).is_ok())?;
    let mut movie = read(Level::Movie, kind::MOOV, payload, &mut damage);
    if movie.child(kind::CMOV).is_some() {
        return None;
    }
    if movie.child(kind::MVHD).is_none() && movie.child(kind::TRAK).is_some() {
        movie.put_in_front(times::new_movie_header());
        damage.note("moov box: no header");
    }
    for track in movie.children_mut().iter_mut().filter(|node| node.kind == kind::TRAK) {
        entries::mend_track(track, &mut damage);
    }
    defaults::mend(&mut movie, &mut damage);
    tables::mend_chunks(&mut movie, &mut damage);
    times::mend(&mut movie, &mut damage);
    if damage.0.is_empty() || movie.child(kind::TRAK).is_none() {
        return None;
    }
    #[cfg(feature = "repair")]
    let bytes = {
        let mut bytes = Vec::with_capacity(payload.len() + HEADER);
        movie.write(&mut bytes);
        bytes
    };
    Some(MendedMovie {
        #[cfg(feature = "repair")]
        bytes,
        #[cfg(feature = "repair")]
        offset: moov.offset,
        damage: damage.0,
    })
}

/// Reads a box with all below it, with right sizes and names as far as they can be told.
fn read<'a>(level: Level, name: FourCc, payload: &'a [u8], damage: &mut Damage) -> Node<'a> {
    let mut found = split(level, payload, damage);
    give_names(level, &mut found, damage);
    let children = found.into_iter().map(|(kind, payload)| match Level::of(level, kind) {
        // QuickTime leaves empty ones behind
        Some(below) if !payload.is_empty() => read(below, kind, payload, damage),
        _ => {
            let mut leaf = Node::leaf(kind, payload);
            tables::mend_leaf(&mut leaf, damage);
            leaf
        }
    });
    let children = children.collect();
    Node {
        kind: name,
        content: Content::Boxes(children),
    }
}

/// Bytes in which two names differ.
fn distance(a: FourCc, b: FourCc) -> usize {
    a.iter().zip(b).filter(|&(a, b)| *a != b).count()
}

fn is_printable(name: FourCc) -> bool {
    // the sign for copyright begins names of QuickTime
    const COPYRIGHT: u8 = 0xA9;
    let is_plain = |byte: &u8| byte.is_ascii_graphic() || *byte == b' ';
    name.iter().all(is_plain) || (name.first() == Some(&COPYRIGHT) && name.iter().skip(1).all(is_plain))
}

/// Whether damage may have made this name out of the other one.
fn is_likely_from(name: FourCc, right: FourCc) -> bool {
    const MOST_BYTES: usize = 2;
    distance(name, right) <= MOST_BYTES || !is_printable(name)
}

/// Gives boxes that have no name of the level the ones of those that are missing and look like them.
fn give_names(level: Level, boxes: &mut [(FourCc, &[u8])], damage: &mut Damage) {
    let is_legal = |name: FourCc| legal(level).contains(&name);
    if boxes.iter().all(|&(name, _)| is_legal(name)) {
        return;
    }
    let is_repeated = |choices: &[FourCc]| matches!(*choices, [kind::TRAK | kind::TREX]);
    let mut rename = |choices: &[FourCc], may_be: &dyn Fn(FourCc, FourCc) -> bool| {
        if boxes.iter().any(|(name, _)| choices.contains(name)) && !is_repeated(choices) {
            return;
        }
        loop {
            let strange = boxes.iter().enumerate().filter(|(_, (name, _))| !is_legal(*name));
            let pairs = strange.flat_map(|(place, &(name, payload))| {
                let fitting = choices
                    .iter()
                    .filter(move |&&right| may_be(name, right) && fits(right, payload));
                fitting.map(move |&right| (distance(name, right), place, right))
            });
            let Some((_, place, right)) = pairs.min() else { break };
            if let Some((name, _)) = boxes.get_mut(place) {
                *name = right;
                damage.note("moov box: a box with a damaged name");
            }
            if !is_repeated(choices) {
                break;
            }
        }
    };
    let (needed, optional) = needed(level);
    let differs_in_one = |name: FourCc, right: FourCc| distance(name, right) == 1;
    // descriptions may have boxes that nobody knows here
    let is_entry = matches!(level, Level::VideoEntry | Level::SoundEntry);
    for choices in needed {
        rename(choices, if is_entry { &differs_in_one } else { &is_likely_from });
    }
    for &choice in optional {
        rename(&[choice], &differs_in_one);
    }
}

#[cfg(test)]
#[cfg(feature = "repair")]
mod tests;
