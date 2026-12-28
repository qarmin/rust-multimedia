//! Chapters in the user data of a movie (`chpl`), as Nero introduced them, and in a track of text, as `QuickTime` has them.

#[cfg(feature = "convert")]
use super::Mp4Demuxer;
use super::{
    assembly::{copy_box, write_box, write_full_box},
    boxes::{FourCc, Mp4Box},
};
#[cfg(feature = "convert")]
use crate::containers::{
    Demuxer,
    convert::{Chapter, TextFormat, text_of},
};
use crate::{containers::rewrite::Changes, reader::ByteReader};

const CHPL: FourCc = *b"chpl";
const UDTA: FourCc = *b"udta";
/// Of a second.
const TICKS: f64 = 1e7;
/// Unknown bytes between the header of the box and the number of chapters.
const RESERVED: usize = 4;

/// A chapter, which lasts until the next one.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Entry {
    /// Seconds.
    pub(super) start: f64,
    pub(super) title: Vec<u8>,
}

/// Those that can be read, by their start.
pub(super) fn read(udta: &Mp4Box<'_>) -> Vec<Entry> {
    const VERSION_AND_FLAGS: usize = 4;
    let Some(chpl) = udta.child(CHPL) else {
        return Vec::new();
    };
    let mut reader = ByteReader::new(chpl.payload, chpl.payload_offset, "chpl box");
    let count = reader
        .skip(VERSION_AND_FLAGS + RESERVED)
        .and_then(|()| reader.u8())
        .unwrap_or(0);
    let entries = (0..count).map_while(|_| {
        let ticks = reader.u64_be().ok()?;
        let length = reader.u8().ok()?;
        Some(Entry {
            start: ticks as f64 / TICKS,
            title: reader.bytes(length.into()).ok()?.to_vec(),
        })
    });
    let mut entries: Vec<_> = entries.collect();
    entries.sort_by(|a, b| a.start.total_cmp(&b.start));
    entries
}

/// As many as the box can count, with titles as long as it can hold.
pub(super) fn write(out: &mut Vec<u8>, entries: &[Entry]) {
    const VERSION: u8 = 1;
    const MOST: usize = u8::MAX as usize;
    let entries = entries.get(..MOST).unwrap_or(entries);
    write_full_box(out, CHPL, VERSION, |out| {
        out.extend([0; RESERVED]);
        out.push(entries.len() as u8);
        for entry in entries {
            out.extend(((entry.start * TICKS).round() as u64).to_be_bytes());
            let title = shortened(&entry.title, MOST);
            out.push(title.len() as u8);
            out.extend_from_slice(title);
        }
    });
}

/// Cuts UTF-8 between two characters.
fn shortened(text: &[u8], most: usize) -> &[u8] {
    const CONTINUES: u8 = 0b10;
    let is_border = |at: &usize| text.get(*at).is_none_or(|byte| byte >> 6 != CONTINUES);
    let end = (0..=most.min(text.len())).rev().find(is_border).unwrap_or(0);
    text.get(..end).unwrap_or_default()
}

/// Copies the user data of a movie, with its chapters at their new times.
pub(super) fn copy_user_data(out: &mut Vec<u8>, udta: &Mp4Box<'_>, changes: &Changes) {
    let old = read(udta);
    let behind = behind(changes);
    if (old.is_empty() && behind.is_empty()) || changes.parts.is_empty() {
        copy_box(out, udta);
        return;
    }
    let ends = old.iter().skip(1).map(|next| next.start).chain([f64::MAX]);
    let mut moved: Vec<_> = old
        .iter()
        .zip(ends)
        .filter_map(|(entry, end)| {
            let place = changes.place(&(entry.start..end))?;
            Some(Entry {
                start: place.start,
                title: entry.title.clone(),
            })
        })
        .collect();
    moved.extend(behind);
    write_box(out, udta.kind, |out| {
        let mut is_missing = !moved.is_empty();
        for child in udta.children().flatten() {
            if child.kind != CHPL {
                copy_box(out, &child);
            } else if std::mem::take(&mut is_missing) {
                write(out, &moved);
            }
        }
        if is_missing {
            write(out, &moved);
        }
    });
}

/// The same for a movie that has no user data.
pub(super) fn add_user_data(out: &mut Vec<u8>, changes: &Changes) {
    let behind = behind(changes);
    if !behind.is_empty() {
        write_box(out, UDTA, |out| write(out, &behind));
    }
}

#[cfg(feature = "convert")]
fn behind(changes: &Changes) -> Vec<Entry> {
    let chapters = changes.chapters_behind.iter();
    chapters
        .map(|chapter| Entry {
            start: chapter.start,
            title: chapter.title.clone().into_bytes(),
        })
        .collect()
}

#[cfg(not(feature = "convert"))]
const fn behind(_changes: &Changes) -> Vec<Entry> {
    Vec::new()
}

/// The texts of a track as titles; an empty one ends the chapter before it.
#[cfg(feature = "convert")]
pub(super) fn of_track(demuxer: &Mp4Demuxer<'_>, track: u32) -> Vec<Chapter> {
    const MOST: usize = 10_000;
    let mut chapters: Vec<Chapter> = Vec::new();
    let known = demuxer.tracks.iter().find(|known| known.info.id == track);
    let Some(base) = known.map(|known| known.info.time_base) else {
        return chapters;
    };
    let mut texts = demuxer.clone();
    if texts.seek(track, i64::MIN).is_err() {
        return chapters;
    }
    for _ in 0..MOST {
        let Ok(Some(packet)) = texts.next_packet() else { break };
        let start = base.seconds(packet.pts.unwrap_or(0).max(0));
        let title = text_of(&packet.data, TextFormat::Chapters).unwrap_or_default();
        // the edit list may hide the ones at the beginning
        if chapters.last().is_some_and(|last| last.start >= start) {
            chapters.pop();
        }
        if !title.is_empty() {
            chapters.push(Chapter {
                start,
                end: None,
                title,
            });
        } else if let Some(last) = chapters.last_mut() {
            last.end.get_or_insert(start);
        }
    }
    chapters
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::containers::{mp4::boxes::Boxes, rewrite::Part};
    #[cfg(feature = "convert")]
    use crate::{
        containers::mp4::{assembly::put, boxes::kind},
        limits::{Cancel, Limits},
    };

    /// A file with nothing but a track of three texts of a second each, which is also the one that refers to it.
    #[cfg(feature = "convert")]
    fn file_with_titles() -> Vec<u8> {
        const SCALE: u32 = 1000;
        const TRACK: u32 = 1;
        const TEXTS: [&[u8]; 3] = [b"\0\x02ab", b"\0\0", b"\0\x01c"];
        const MEDIA_AT: u32 = 8;
        let full = |out: &mut Vec<u8>, kind: FourCc, values: &[u32]| {
            write_full_box(out, kind, 0, |out| {
                for &value in values {
                    put(out, value);
                }
            });
        };
        let mut file = Vec::new();
        write_box(&mut file, *b"mdat", |out| out.extend(TEXTS.concat()));
        write_box(&mut file, kind::MOOV, |out| {
            full(out, kind::MVHD, &[0, 0, SCALE, 3 * SCALE]);
            write_box(out, kind::TRAK, |out| {
                // its number lies behind two times, its matrix behind the other fields
                let header = [&[0, 0, TRACK][..], &[0; 6], &[1 << 16, 0, 0, 0, 1 << 16, 0]].concat();
                full(out, kind::TKHD, &header);
                write_box(out, *b"tref", |out| write_box(out, *b"chap", |out| put(out, TRACK)));
                write_box(out, kind::MDIA, |out| {
                    full(out, kind::MDHD, &[0, 0, SCALE, 3 * SCALE]);
                    full(out, kind::HDLR, &[0, u32::from_be_bytes(*b"text")]);
                    write_box(out, kind::MINF, |out| {
                        write_box(out, kind::STBL, |out| {
                            full(out, kind::STSD, &[1, 8, u32::from_be_bytes(*b"text")]);
                            full(out, kind::STTS, &[1, 3, SCALE]);
                            full(out, kind::STSC, &[1, 1, 3, 1]);
                            full(out, kind::STSZ, &[0, 3, 4, 2, 3]);
                            full(out, kind::STCO, &[1, MEDIA_AT]);
                        });
                    });
                });
            });
        });
        file
    }

    #[cfg(feature = "convert")]
    #[test]
    fn texts_of_a_track_are_titles() {
        let file = file_with_titles();
        let demuxer = Mp4Demuxer::new(&file, Limits::default(), &Cancel::default()).unwrap();
        let chapter = |start: f64, end: Option<f64>, title: &str| Chapter {
            start,
            end,
            title: title.to_owned(),
        };
        let expected = [chapter(0.0, Some(1.0), "ab"), chapter(2.0, None, "c")];
        assert_eq!(demuxer.own_story().chapters, expected);
        assert!(of_track(&demuxer, 2).is_empty());
    }

    fn entry(start: f64, title: &str) -> Entry {
        Entry {
            start,
            title: title.as_bytes().to_vec(),
        }
    }

    fn first(data: &[u8]) -> Mp4Box<'_> {
        Boxes::new(data, 0).next().unwrap().unwrap()
    }

    #[test]
    fn chapters_read_back_and_move() {
        let mut udta = Vec::new();
        write_box(&mut udta, *b"udta", |out| {
            write(out, &[entry(0.0, "a"), entry(5.0, "b"), entry(9.0, "c")]);
        });
        let changes = Changes {
            parts: vec![Part {
                old: 6.0..12.0,
                start: 0.0,
            }],
            ..Changes::default()
        };
        let mut new = Vec::new();
        copy_user_data(&mut new, &first(&udta), &changes);
        assert_eq!(read(&first(&new)), [entry(0.0, "b"), entry(3.0, "c")]);
        new.clear();
        copy_user_data(&mut new, &first(&udta), &Changes::default());
        assert_eq!(new, udta);
    }

    #[cfg(feature = "convert")]
    #[test]
    fn chapters_of_files_behind_are_added() {
        let changes = Changes {
            parts: vec![Part {
                old: 0.0..20.0,
                start: 0.0,
            }],
            chapters_behind: vec![Chapter {
                start: 12.0,
                end: None,
                title: "b".to_owned(),
            }],
            ..Changes::default()
        };
        for old in [vec![], vec![entry(0.0, "a")]] {
            let mut udta = Vec::new();
            write_box(&mut udta, UDTA, |out| {
                if !old.is_empty() {
                    write(out, &old);
                }
            });
            let mut new = Vec::new();
            copy_user_data(&mut new, &first(&udta), &changes);
            let expected: Vec<_> = old.into_iter().chain([entry(12.0, "b")]).collect();
            assert_eq!(read(&first(&new)), expected);
        }
        let mut new = Vec::new();
        add_user_data(&mut new, &changes);
        assert_eq!(read(&first(&new)), [entry(12.0, "b")]);
        new.clear();
        add_user_data(&mut new, &Changes::default());
        assert!(new.is_empty());
    }

    #[test]
    fn long_titles_are_cut_between_characters() {
        let title = "ą".repeat(200);
        let cut = shortened(title.as_bytes(), 255);
        assert_eq!(cut.len(), 254);
        assert_eq!(shortened(b"abc", 255), b"abc");
    }
}
