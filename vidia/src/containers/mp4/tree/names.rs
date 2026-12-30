//! Which boxes belong where, and what each looks like inside.

use super::{
    super::boxes::{FourCc, be32, kind},
    split::tiles,
};

pub(super) const VMHD: FourCc = *b"vmhd";
pub(super) const SMHD: FourCc = *b"smhd";
pub(super) const DINF: FourCc = *b"dinf";
pub(super) const DREF: FourCc = *b"dref";

/// Boxes with nothing in them.
pub(super) const UNUSED: [FourCc; 3] = [*b"free", *b"skip", *b"wide"];

/// A box that holds others.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Level {
    Movie,
    Fragments,
    Track,
    Edits,
    Media,
    Information,
    DataPlaces,
    Tables,
    VideoEntry,
    SoundEntry,
}

impl Level {
    /// The level of a child.
    pub(super) const fn of(parent: Self, child: FourCc) -> Option<Self> {
        match (parent, child) {
            (Self::Movie, kind::TRAK) => Some(Self::Track),
            (Self::Movie, kind::MVEX) => Some(Self::Fragments),
            (Self::Track, kind::EDTS) => Some(Self::Edits),
            (Self::Track, kind::MDIA) => Some(Self::Media),
            (Self::Media, kind::MINF) => Some(Self::Information),
            (Self::Information, DINF) => Some(Self::DataPlaces),
            (Self::Information, kind::STBL) => Some(Self::Tables),
            _ => None,
        }
    }
}

pub(super) const FILE: [FourCc; 12] = [
    *b"ftyp", *b"mdat", *b"moof", *b"mfra", *b"free", *b"skip", *b"wide", *b"uuid", *b"sidx", *b"styp", *b"pnot",
    *b"PICT",
];

/// Names of boxes that may be there, with those that say that nothing is there.
pub(super) const fn legal(level: Level) -> &'static [FourCc] {
    match level {
        Level::Movie => {
            const {
                &[
                    *b"mvhd", *b"trak", *b"mvex", *b"udta", *b"meta", *b"iods", *b"cmov", *b"ctab", *b"clip", *b"prfl",
                    *b"pssh", *b"rmra", *b"uuid", *b"free", *b"skip", *b"wide",
                ]
            }
        }
        Level::Fragments => {
            const {
                &[
                    *b"mehd", *b"trex", *b"leva", *b"trep", *b"uuid", *b"free", *b"skip", *b"wide",
                ]
            }
        }
        Level::Track => {
            const {
                &[
                    *b"tkhd", *b"edts", *b"mdia", *b"udta", *b"meta", *b"tref", *b"tapt", *b"clip", *b"matt", *b"load",
                    *b"imap", *b"trgr", *b"txas", *b"uuid", *b"free", *b"skip", *b"wide",
                ]
            }
        }
        Level::Edits => const { &[*b"elst", *b"free", *b"skip", *b"wide"] },
        Level::Media => {
            const {
                &[
                    *b"mdhd", *b"hdlr", *b"minf", *b"elng", *b"udta", *b"meta", *b"uuid", *b"free", *b"skip", *b"wide",
                ]
            }
        }
        Level::Information => {
            const {
                &[
                    *b"vmhd", *b"smhd", *b"hmhd", *b"nmhd", *b"sthd", *b"gmhd", *b"hdlr", *b"dinf", *b"stbl", *b"code",
                    *b"uuid", *b"free", *b"skip", *b"wide",
                ]
            }
        }
        Level::DataPlaces => const { &[*b"dref", *b"free", *b"skip", *b"wide"] },
        Level::Tables => {
            const {
                &[
                    *b"stsd", *b"stts", *b"ctts", *b"cslg", *b"stss", *b"stps", *b"stsc", *b"stsz", *b"stz2", *b"stco",
                    *b"co64", *b"sdtp", *b"sbgp", *b"sgpd", *b"subs", *b"saiz", *b"saio", *b"stsh", *b"padb", *b"stdp",
                    *b"sidx", *b"uuid", *b"free", *b"skip", *b"wide",
                ]
            }
        }
        Level::VideoEntry => {
            const {
                &[
                    *b"avcC", *b"hvcC", *b"av1C", *b"vpcC", *b"esds", *b"glbl", *b"pasp", *b"colr", *b"fiel", *b"btrt",
                    *b"clap", *b"mdcv", *b"clli", *b"SmDm", *b"CoLL", *b"dvcC", *b"dvvC", *b"dvwC", *b"sinf", *b"gama",
                    *b"uuid", *b"free", *b"skip", *b"wide",
                ]
            }
        }
        Level::SoundEntry => {
            const {
                &[
                    *b"esds", *b"wave", *b"chan", *b"dOps", *b"dfLa", *b"dac3", *b"dec3", *b"alac", *b"ddts", *b"srat",
                    *b"btrt", *b"sinf", *b"pcmC", *b"chnl", *b"uuid", *b"free", *b"skip", *b"wide",
                ]
            }
        }
    }
}

/// Whether the box holds the tracks or their tables, so that it has no place on another level.
pub(super) fn is_structure(name: FourCc) -> bool {
    const LEVELS: [Level; 8] = [
        Level::Movie,
        Level::Fragments,
        Level::Track,
        Level::Edits,
        Level::Media,
        Level::Information,
        Level::DataPlaces,
        Level::Tables,
    ];
    LEVELS.iter().any(|&level| {
        let (needed, optional) = needed(level);
        needed.iter().any(|choices| choices.contains(&name)) || optional.contains(&name)
    })
}

/// What has to be there, one out of each list, and what else must not get lost.
pub(super) const fn needed(level: Level) -> (&'static [&'static [FourCc]], &'static [FourCc]) {
    match level {
        Level::Movie => const { (&[&[kind::MVHD], &[kind::TRAK]], &[kind::MVEX]) },
        Level::Fragments => const { (&[&[kind::TREX]], &[]) },
        Level::Track => const { (&[&[kind::TKHD], &[kind::MDIA]], &[kind::EDTS]) },
        Level::Edits => const { (&[&[kind::ELST]], &[]) },
        Level::Media => const { (&[&[kind::MDHD], &[kind::HDLR], &[kind::MINF]], &[]) },
        Level::Information => {
            const {
                (
                    &[
                        &[kind::STBL],
                        &[DINF],
                        &[VMHD, SMHD, *b"nmhd", *b"gmhd", *b"hmhd", *b"sthd"],
                    ],
                    &[],
                )
            }
        }
        Level::DataPlaces => const { (&[&[DREF]], &[]) },
        Level::Tables => {
            const {
                (
                    &[
                        &[kind::STSD],
                        &[kind::STTS],
                        &[kind::STSC],
                        &[kind::STSZ, kind::STZ2],
                        &[kind::STCO, kind::CO64],
                    ],
                    &[kind::CTTS, kind::STSS],
                )
            }
        }
        Level::VideoEntry => const { (&[&[*b"avcC", *b"hvcC", *b"av1C", *b"vpcC", *b"esds"]], &[]) },
        Level::SoundEntry => {
            const {
                (
                    &[&[*b"esds", *b"wave", *b"dOps", *b"dfLa", *b"dac3", *b"dec3", *b"alac"]],
                    &[],
                )
            }
        }
    }
}

/// Bytes of a header in its two versions.
pub(super) const fn header_lengths(name: FourCc) -> Option<[usize; 2]> {
    match name {
        kind::MVHD => Some([100, 112]),
        kind::TKHD => Some([84, 96]),
        kind::MDHD => Some([24, 36]),
        _ => None,
    }
}

/// Bytes in front of the records of a table and of each of them.
pub(super) const fn record_layout(name: FourCc) -> Option<(usize, usize)> {
    match name {
        kind::STTS | kind::CTTS | kind::CO64 => Some((8, 8)),
        kind::STSS | kind::STPS | kind::STCO => Some((8, 4)),
        kind::STSC => Some((8, 12)),
        kind::STSZ => Some((12, 4)),
        _ => None,
    }
}

/// Whether the content may be that of a box with this name.
pub(super) fn fits(name: FourCc, payload: &[u8]) -> bool {
    let length = payload.len();
    if let Some(lengths) = header_lengths(name) {
        return lengths.contains(&length);
    }
    if let Some((front, record)) = record_layout(name) {
        return length >= front && (length - front).is_multiple_of(record) && payload.first() <= Some(&1);
    }
    let holds = |level: Level| {
        let (needed, _) = needed(level);
        needed
            .iter()
            .any(|choices| choices.iter().any(|name| has_name(payload, *name)))
    };
    match &name {
        b"trak" => holds(Level::Track),
        b"mdia" => holds(Level::Media),
        b"minf" => holds(Level::Information),
        b"stbl" => holds(Level::Tables),
        b"edts" => holds(Level::Edits),
        b"dinf" => holds(Level::DataPlaces),
        b"mvex" => has_name(payload, kind::TREX),
        b"hdlr" => length >= 20 && payload.first() == Some(&0),
        b"elst" => {
            let count = be32(payload, 4).unwrap_or(0) as usize;
            count > 0
                && [12, 20]
                    .iter()
                    .any(|record| Some(length - 8) == count.checked_mul(*record))
        }
        b"trex" => length == 24,
        b"dref" => length >= 20,
        b"vmhd" => length == 12,
        b"smhd" => length == 8,
        b"nmhd" | b"sthd" => length == 4,
        b"stsd" => payload.get(8..).is_some_and(tiles),
        b"avcC" | b"hvcC" => length >= 7 && payload.first() <= Some(&1),
        b"av1C" => length >= 4 && payload.first() == Some(&0x81),
        b"vpcC" => length >= 8 && payload.first() <= Some(&1),
        b"esds" => length >= 20 && payload.first_chunk() == Some(&[0; 4]) && matches!(payload.get(4), Some(3 | 4)),
        b"dOps" => length >= 11,
        b"dfLa" => length >= 38,
        b"dac3" => length == 3,
        b"alac" => length >= 28,
        _ => false,
    }
}

fn has_name(payload: &[u8], name: FourCc) -> bool {
    memchr::memmem::find(payload, &name).is_some()
}

/// Whether the content has exactly the size that its own fields tell.
pub(super) fn is_full(name: FourCc, payload: &[u8]) -> bool {
    if name == kind::STSZ && be32(payload, 4) != Some(0) {
        return payload.len() == 12;
    }
    let Some((front, record)) = record_layout(name) else {
        return header_lengths(name).is_some() && fits(name, payload);
    };
    let count = be32(payload, front - 4).and_then(|count| (count as usize).checked_mul(record));
    count.and_then(|bytes| bytes.checked_add(front)) == Some(payload.len())
}
