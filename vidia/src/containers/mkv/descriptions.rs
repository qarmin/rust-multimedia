//! What a new Matroska file takes over from the parts of the old one that surround the clusters.

use std::collections::BTreeMap;

#[cfg(feature = "convert")]
use super::skeleton::{chapter_atoms, write_chapters};
use super::{
    MkvDemuxer,
    element::{Element, id},
    head::belongs,
    light,
    tracks::{COLOR_CODES, FULL_RANGE, INTERLACED, LIMITED_RANGE, PROGRESSIVE, Packing},
    writer::{write_element, write_unsigned},
};
use crate::{
    containers::rewrite::{Changes, NewVideo},
    media::Scanning,
};

/// Times of chapters are in nanoseconds.
const NANOSECONDS: f64 = 1e9;
/// `FieldOrder` of frames that hold the lines of both fields in turn.
const TOP_FIRST: u64 = 9;
const BOTTOM_FIRST: u64 = 14;
const UNKNOWN_ORDER: u64 = 2;
/// Chapters inside of chapters.
const DEEPEST: usize = 8;
/// Names of tags that programs write to say how large a track is.
const STATISTICS: [&[u8]; 4] = [b"BPS", b"DURATION", b"NUMBER_OF_FRAMES", b"NUMBER_OF_BYTES"];
const STATISTICS_PREFIX: &[u8] = b"_STATISTICS";

type Replace<'r> = dyn FnMut(&Element, &[u8]) -> Option<Vec<u8>> + 'r;

impl MkvDemuxer<'_> {
    /// Copies the children of an element; `replace` returns `None` to leave one out, or what stands for it when that is
    /// not empty.
    fn copy_children(&self, parent: &Element, replace: &mut Replace<'_>) -> Vec<u8> {
        let mut payload = Vec::new();
        // behind damage nothing can be read
        let bytes = self.bytes_at(parent.offset);
        for child in parent.children(bytes).map_while(Result::ok) {
            // the checksum is that of the old content
            if matches!(child.id, id::CRC32 | id::VOID) || !belongs(child.id, parent.id) {
                continue;
            }
            match replace(&child, bytes) {
                Some(new) if new.is_empty() => {
                    let bytes = child.end.and_then(|end| bytes.get(child.offset..end));
                    payload.extend_from_slice(bytes.unwrap_or_default());
                }
                Some(new) => payload.extend(new),
                None => {}
            }
        }
        payload
    }

    pub(super) fn copy_top_level(
        &self,
        out: &mut Vec<u8>,
        id: u32,
        mut replace: impl FnMut(&Element, &[u8]) -> Option<Vec<u8>>,
    ) {
        let found = self.find_top_level(id);
        let is_whole = |found: &Element| found.end.is_some_and(|end| end <= self.data.len());
        if let Some(found) = found.filter(is_whole) {
            let payload = self.copy_children(&found, &mut replace);
            if !payload.is_empty() {
                write_element(out, id, &payload);
            }
        }
    }

    /// `delays` are ticks that the times of a track are late in the new file.
    pub(super) fn copy_tracks(
        &self,
        out: &mut Vec<u8>,
        changes: &Changes,
        video: Option<&NewVideo>,
        delays: &BTreeMap<u32, i64>,
    ) {
        let tick = self.tracks.first().map_or(1, |track| track.info.time_base.numerator);
        self.copy_top_level(out, id::TRACKS, |child, data| {
            if child.id != id::TRACK_ENTRY {
                return Some(Vec::new());
            }
            // no block can belong to a track whose number is lost
            let number = child.child(data, id::TRACK_NUMBER)?.unsigned(data)?;
            let kept = u32::try_from(number).ok().filter(|&number| changes.keeps(number))?;
            if let Some(video) = video.filter(|video| u64::from(video.track) == number) {
                return Some(self.new_track(child, video));
            }
            let delay = delays.get(&kept).copied().filter(|&delay| delay > 0);
            let is_unpacked = self
                .track(kept)
                .is_some_and(|track| !matches!(track.packing, Packing::None | Packing::Kept));
            if !is_unpacked && delay.is_none() {
                return Some(Vec::new());
            }
            let mut is_kept =
                |part: &Element, _: &[u8]| (!is_unpacked || part.id != id::CONTENT_ENCODINGS).then(Vec::new);
            let mut content = self.copy_children(child, &mut is_kept);
            if let Some(delay) = delay {
                write_unsigned(
                    &mut content,
                    id::CODEC_DELAY,
                    delay.cast_unsigned().saturating_mul(tick.into()),
                );
            }
            let mut entry = Vec::new();
            write_element(&mut entry, id::TRACK_ENTRY, &content);
            Some(entry)
        });
    }

    /// The entry of a track whose video is encoded in another way: its name, its language and what is known about the
    /// look of the pictures stay.
    fn new_track(&self, old: &Element, video: &NewVideo) -> Vec<u8> {
        /// They describe the old codec.
        const OUTDATED: [u32; 10] = [
            id::CODEC_ID,
            id::CODEC_PRIVATE,
            id::CODEC_NAME,
            id::CODEC_DELAY,
            id::SEEK_PRE_ROLL,
            id::DEFAULT_FIELD_DURATION,
            id::VIDEO,
            id::CONTENT_ENCODINGS,
            id::BLOCK_ADDITION_MAPPING,
            id::MAX_BLOCK_ADDITION_ID,
        ];
        const KEPT: [u32; 2] = [id::PROJECTION, id::STEREO_MODE];
        /// Depth and sampling of the old pictures, and the light, which `video` tells.
        const OLD_SAMPLES: [u32; 6] = [
            id::BITS_PER_CHANNEL,
            id::CHROMA_SUBSAMPLING_HORZ,
            id::CHROMA_SUBSAMPLING_VERT,
            id::MASTERING_METADATA,
            id::MAX_CLL,
            id::MAX_FALL,
        ];
        let mut entry = self.copy_children(old, &mut |part, _| {
            let is_outdated = OUTDATED.contains(&part.id) || (video.has_new_rate && part.id == id::DEFAULT_DURATION);
            (!is_outdated).then(Vec::new)
        });
        write_element(&mut entry, id::CODEC_ID, video.matroska_id.as_bytes());
        if !video.config.is_empty() {
            write_element(&mut entry, id::CODEC_PRIVATE, &video.config);
        }
        let mut look = Vec::new();
        write_unsigned(&mut look, id::PIXEL_WIDTH, video.width.into());
        write_unsigned(&mut look, id::PIXEL_HEIGHT, video.height.into());
        let (width, height) = video.pixel_aspect.on_screen((video.width, video.height));
        write_unsigned(&mut look, id::DISPLAY_WIDTH, width.into());
        write_unsigned(&mut look, id::DISPLAY_HEIGHT, height.into());
        match video.scanning {
            Some(Scanning::Interlaced { top_first }) => {
                write_unsigned(&mut look, id::FLAG_INTERLACED, INTERLACED);
                let order = match top_first {
                    Some(true) => TOP_FIRST,
                    Some(false) => BOTTOM_FIRST,
                    None => UNKNOWN_ORDER,
                };
                write_unsigned(&mut look, id::FIELD_ORDER, order);
            }
            Some(Scanning::SeparateFields) => write_unsigned(&mut look, id::FLAG_INTERLACED, INTERLACED),
            Some(Scanning::Progressive) => write_unsigned(&mut look, id::FLAG_INTERLACED, PROGRESSIVE),
            None => {}
        }
        let old_look = old.child(self.bytes_at(old.offset), id::VIDEO);
        let old_colour = old_look.and_then(|look| look.child(self.bytes_at(look.offset), id::COLOUR));
        let mut colour = old_colour.map_or_else(Vec::new, |old| {
            self.copy_children(&old, &mut |part, _| {
                let is_told_anew = OLD_SAMPLES.contains(&part.id)
                    || (video.color.is_some() && (part.id == id::RANGE || COLOR_CODES.contains(&part.id)));
                (!is_told_anew).then(Vec::new)
            })
        });
        if let Some(color) = video.color {
            for (id, code) in COLOR_CODES.into_iter().zip(color.codes()) {
                write_unsigned(&mut colour, id, code.into());
            }
            let range = if color.full_range { FULL_RANGE } else { LIMITED_RANGE };
            write_unsigned(&mut colour, id::RANGE, range);
        }
        light::write(&mut colour, video.hdr);
        if !colour.is_empty() {
            write_element(&mut look, id::COLOUR, &colour);
        }
        if let Some(old) = old_look {
            look.extend(self.copy_children(&old, &mut |part, _| KEPT.contains(&part.id).then(Vec::new)));
        }
        write_element(&mut entry, id::VIDEO, &look);
        let mut new = Vec::new();
        write_element(&mut new, id::TRACK_ENTRY, &entry);
        new
    }

    /// Chapters move with the pictures; those of parts that are gone are left out.
    pub(super) fn copy_chapters(&self, out: &mut Vec<u8>, changes: &Changes) {
        #[cfg(feature = "convert")]
        let start = out.len();
        #[cfg(feature = "convert")]
        let mut behind = &changes.chapters_behind[..];
        self.copy_top_level(out, id::CHAPTERS, |edition, _| {
            if edition.id != id::EDITION_ENTRY || (changes.parts.is_empty() && self.moved_by == 0) {
                return Some(Vec::new());
            }
            let mut content = self.copy_children(edition, &mut |part, _| {
                let is_kept = part.id != id::CHAPTER_ATOM;
                is_kept.then(Vec::new)
            });
            content.extend(self.moved_chapters(edition, changes, 0));
            #[cfg(feature = "convert")]
            content.extend(chapter_atoms(
                std::mem::take(&mut behind),
                self.free_chapter_number(edition),
            ));
            let mut new = Vec::new();
            write_element(&mut new, id::EDITION_ENTRY, &content);
            Some(new)
        });
        #[cfg(feature = "convert")]
        if out.len() == start && !behind.is_empty() {
            write_element(out, id::CHAPTERS, &write_chapters(behind));
        }
    }

    /// Behind the numbers of all chapters of an edition.
    #[cfg(feature = "convert")]
    fn free_chapter_number(&self, edition: &Element) -> u64 {
        /// Many programs choose them by chance out of 64 bits.
        const HIGHEST: u64 = 1 << 63;
        let parts = edition.children(self.bytes_at(edition.offset)).map_while(Result::ok);
        let atoms = parts.filter(|part| part.id == id::CHAPTER_ATOM);
        let numbers = atoms.filter_map(|atom| {
            atom.child(self.bytes_at(atom.offset), id::CHAPTER_UID)?
                .unsigned(self.bytes_at(atom.offset))
        });
        numbers
            .filter(|&number| number < HIGHEST)
            .max()
            .map_or(1, |last| last + 1)
    }

    /// The chapters of an edition or of another chapter at their new times.
    fn moved_chapters(&self, parent: &Element, changes: &Changes, depth: usize) -> Vec<u8> {
        let seconds = |chapter: &Element, id| {
            let time = chapter
                .child(self.bytes_at(chapter.offset), id)?
                .unsigned(self.bytes_at(chapter.offset))?;
            Some(time as f64 / NANOSECONDS + self.seconds_moved())
        };
        let mut moved = Vec::new();
        if depth > DEEPEST {
            return moved;
        }
        let children = parent.children(self.bytes_at(parent.offset)).map_while(Result::ok);
        let chapters: Vec<_> = children.filter(|child| child.id == id::CHAPTER_ATOM).collect();
        for (index, chapter) in chapters.iter().enumerate() {
            let start = seconds(chapter, id::CHAPTER_START).unwrap_or(0.0);
            let following = chapters.iter().skip(index + 1);
            let next = following.filter_map(|next| seconds(next, id::CHAPTER_START));
            let end = seconds(chapter, id::CHAPTER_END).or_else(|| next.min_by(f64::total_cmp));
            let end = end.filter(|&end| end > start).unwrap_or(f64::MAX);
            let Some(place) = changes.place(&(start..end)) else {
                continue;
            };
            let mut content = self.copy_children(chapter, &mut |part, _| {
                let is_kept = !matches!(part.id, id::CHAPTER_START | id::CHAPTER_END | id::CHAPTER_ATOM);
                is_kept.then(Vec::new)
            });
            write_unsigned(&mut content, id::CHAPTER_START, (place.start * NANOSECONDS) as u64);
            if chapter.child(self.bytes_at(chapter.offset), id::CHAPTER_END).is_some() {
                write_unsigned(&mut content, id::CHAPTER_END, (place.end * NANOSECONDS) as u64);
            }
            content.extend(self.moved_chapters(chapter, changes, depth + 1));
            write_element(&mut moved, id::CHAPTER_ATOM, &content);
        }
        moved
    }

    /// Statistics of the tracks are not true any more.
    pub(super) fn copy_tags(&self, out: &mut Vec<u8>) {
        self.copy_top_level(out, id::TAGS, |tag, _| {
            if tag.id != id::TAG {
                return Some(Vec::new());
            }
            let mut count = 0;
            let content = self.copy_children(tag, &mut |part, data| {
                if part.id != id::SIMPLE_TAG {
                    return Some(Vec::new());
                }
                let name = part.child(data, id::TAG_NAME).map(|name| name.string(data));
                let is_outdated = name.is_some_and(|name| {
                    STATISTICS.iter().any(|known| {
                        // some programs add the language
                        name.strip_prefix(*known)
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with(b"-"))
                    }) || name.starts_with(STATISTICS_PREFIX)
                });
                count += usize::from(!is_outdated);
                (!is_outdated).then(Vec::new)
            });
            let mut new = Vec::new();
            write_element(&mut new, id::TAG, &content);
            (count > 0).then_some(new)
        });
    }
}
