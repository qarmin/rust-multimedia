//! What a field means, and how each kind of tag calls it.

use std::{convert::Infallible, fmt, str::FromStr};

use self::TagKey as Key;
use super::free_names::{FreeName, plain};

/// Meaning of a field, the same for all kinds of tags.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]
#[non_exhaustive]
pub enum TagKey {
    Title,
    Subtitle,
    Artist,
    Album,
    AlbumArtist,
    Composer,
    Conductor,
    Genre,
    /// As it is written, usually a year or `YYYY-MM-DD`.
    Date,
    TrackNumber,
    TrackTotal,
    DiscNumber,
    DiscTotal,
    /// Of a work with several movements, whose name is `MOVEMENTNAME`.
    MovementNumber,
    MovementTotal,
    Comment,
    Lyrics,
    Grouping,
    Bpm,
    Isrc,
    Copyright,
    Publisher,
    Language,
    Encoder,
    EncodedBy,
    /// 1 when the tracks of the album have different artists.
    Compilation,
    TitleSort,
    ArtistSort,
    AlbumSort,
    AlbumArtistSort,
    ComposerSort,
    /// Any other name; upper and lower case are the same. Fields such as `ORIGINALDATE`, `LYRICIST`, `PERFORMER`, `CATALOGNUMBER` or `MUSICBRAINZ_ALBUMID`, which each kind of tag spells in its own way, are always shown under the name that they have in Vorbis Comment.
    Custom(String),
}

/// How the kinds of tags call a field. Without a name of its own it is kept as a custom field, if the kind has such.
pub(super) struct Names {
    pub(super) key: TagKey,
    /// Also the one shown to users.
    pub(super) vorbis: &'static str,
    pub(super) id3: Option<[u8; 4]>,
    pub(super) ape: &'static str,
    pub(super) mp4: Option<[u8; 4]>,
    pub(super) info: Option<[u8; 4]>,
    #[cfg_attr(not(feature = "asf"), expect(dead_code, reason = "a table for all kinds"))]
    pub(super) asf: Option<&'static str>,
}

const fn names(
    key: TagKey,
    vorbis: &'static str,
    id3: Option<[u8; 4]>,
    ape: &'static str,
    mp4: Option<[u8; 4]>,
    info: Option<[u8; 4]>,
    asf: Option<&'static str>,
) -> Names {
    Names {
        key,
        vorbis,
        id3,
        ape,
        mp4,
        info,
        asf,
    }
}

#[rustfmt::skip]
static NAMES: [Names; 31] = [
    names(Key::Title, "TITLE", Some(*b"TIT2"), "Title", Some(*b"\xa9nam"), Some(*b"INAM"), Some("Title")),
    names(Key::Subtitle, "SUBTITLE", Some(*b"TIT3"), "Subtitle", None, None, Some("WM/SubTitle")),
    names(Key::Artist, "ARTIST", Some(*b"TPE1"), "Artist", Some(*b"\xa9ART"), Some(*b"IART"), Some("Author")),
    names(Key::Album, "ALBUM", Some(*b"TALB"), "Album", Some(*b"\xa9alb"), Some(*b"IPRD"), Some("WM/AlbumTitle")),
    names(Key::AlbumArtist, "ALBUMARTIST", Some(*b"TPE2"), "Album Artist", Some(*b"aART"), None, Some("WM/AlbumArtist")),
    names(Key::Composer, "COMPOSER", Some(*b"TCOM"), "Composer", Some(*b"\xa9wrt"), Some(*b"IMUS"), Some("WM/Composer")),
    names(Key::Conductor, "CONDUCTOR", Some(*b"TPE3"), "Conductor", None, None, Some("WM/Conductor")),
    names(Key::Genre, "GENRE", Some(*b"TCON"), "Genre", Some(*b"\xa9gen"), Some(*b"IGNR"), Some("WM/Genre")),
    names(Key::Date, "DATE", Some(*b"TDRC"), "Year", Some(*b"\xa9day"), Some(*b"ICRD"), Some("WM/Year")),
    names(Key::TrackNumber, "TRACKNUMBER", Some(*b"TRCK"), "Track", Some(*b"trkn"), Some(*b"IPRT"), Some("WM/TrackNumber")),
    names(Key::TrackTotal, "TRACKTOTAL", None, "TRACKTOTAL", None, None, Some("TotalTracks")),
    names(Key::DiscNumber, "DISCNUMBER", Some(*b"TPOS"), "Disc", Some(*b"disk"), None, Some("WM/PartOfSet")),
    names(Key::DiscTotal, "DISCTOTAL", None, "DISCTOTAL", None, None, None),
    names(Key::MovementNumber, "MOVEMENT", Some(*b"MVIN"), "MOVEMENT", Some(*b"\xa9mvi"), None, None),
    names(Key::MovementTotal, "MOVEMENTTOTAL", None, "MOVEMENTTOTAL", Some(*b"\xa9mvc"), None, None),
    names(Key::Comment, "COMMENT", Some(*b"COMM"), "Comment", Some(*b"\xa9cmt"), Some(*b"ICMT"), Some("Description")),
    names(Key::Lyrics, "LYRICS", Some(*b"USLT"), "Lyrics", Some(*b"\xa9lyr"), None, Some("WM/Lyrics")),
    names(Key::Grouping, "GROUPING", Some(*b"TIT1"), "Grouping", Some(*b"\xa9grp"), None, Some("WM/ContentGroupDescription")),
    names(Key::Bpm, "BPM", Some(*b"TBPM"), "BPM", Some(*b"tmpo"), None, Some("WM/BeatsPerMinute")),
    names(Key::Isrc, "ISRC", Some(*b"TSRC"), "ISRC", None, None, Some("WM/ISRC")),
    names(Key::Copyright, "COPYRIGHT", Some(*b"TCOP"), "Copyright", Some(*b"cprt"), Some(*b"ICOP"), Some("Copyright")),
    names(Key::Publisher, "PUBLISHER", Some(*b"TPUB"), "Publisher", None, None, Some("WM/Publisher")),
    names(Key::Language, "LANGUAGE", Some(*b"TLAN"), "Language", None, Some(*b"ILNG"), Some("WM/Language")),
    names(Key::Encoder, "ENCODER", Some(*b"TSSE"), "Encoder", Some(*b"\xa9too"), Some(*b"ISFT"), Some("WM/EncodingSettings")),
    names(Key::EncodedBy, "ENCODEDBY", Some(*b"TENC"), "EncodedBy", None, Some(*b"ITCH"), Some("WM/EncodedBy")),
    names(Key::Compilation, "COMPILATION", Some(*b"TCMP"), "Compilation", Some(*b"cpil"), None, Some("WM/IsCompilation")),
    names(Key::TitleSort, "TITLESORT", Some(*b"TSOT"), "TITLESORT", Some(*b"sonm"), None, Some("WM/TitleSortOrder")),
    names(Key::ArtistSort, "ARTISTSORT", Some(*b"TSOP"), "ARTISTSORT", Some(*b"soar"), None, Some("WM/ArtistSortOrder")),
    names(Key::AlbumSort, "ALBUMSORT", Some(*b"TSOA"), "ALBUMSORT", Some(*b"soal"), None, Some("WM/AlbumSortOrder")),
    names(Key::AlbumArtistSort, "ALBUMARTISTSORT", Some(*b"TSO2"), "ALBUMARTISTSORT", Some(*b"soaa"), None, Some("WM/AlbumArtistSortOrder")),
    names(Key::ComposerSort, "COMPOSERSORT", Some(*b"TSOC"), "COMPOSERSORT", Some(*b"soco"), None, Some("WM/ComposerSortOrder")),
];

/// Names that other programs use, without spaces and the like.
static ALIASES: [(&str, TagKey); 13] = [
    ("YEAR", Key::Date),
    ("TRACK", Key::TrackNumber),
    ("TOTALTRACKS", Key::TrackTotal),
    ("TRACKCOUNT", Key::TrackTotal),
    ("DISC", Key::DiscNumber),
    ("TOTALDISCS", Key::DiscTotal),
    ("DISCCOUNT", Key::DiscTotal),
    ("DESCRIPTION", Key::Comment),
    ("UNSYNCEDLYRICS", Key::Lyrics),
    ("ORGANIZATION", Key::Publisher),
    ("LABEL", Key::Publisher),
    ("TEMPO", Key::Bpm),
    ("CONTENTGROUP", Key::Grouping),
];

impl TagKey {
    pub(super) fn names(&self) -> Option<&'static Names> {
        NAMES.iter().find(|names| names.key == *self)
    }

    pub(super) fn find(is_it: impl Fn(&Names) -> bool) -> Option<Self> {
        NAMES.iter().find(|names| is_it(names)).map(|names| names.key.clone())
    }

    /// The meaning of a name in Vorbis Comment, APEv2, or typed by a user.
    pub(super) fn of_name(name: &str) -> Self {
        let plain = plain(name);
        let alias = || {
            ALIASES
                .iter()
                .find(|(alias, _)| *alias == plain)
                .map(|(_, key)| key.clone())
        };
        Self::find(|names| names.vorbis == plain)
            .or_else(alias)
            .or_else(|| FreeName::of_plain(&plain).map(FreeName::key))
            .unwrap_or_else(|| Self::Custom(name.to_owned()))
    }

    /// Equal but for the case of a custom name.
    pub(super) fn is_same(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Custom(one), Self::Custom(two)) => {
                let spelled_alike = || {
                    let free = FreeName::of(one)?;
                    Some(free.name == FreeName::of(two)?.name)
                };
                one.eq_ignore_ascii_case(two) || spelled_alike().unwrap_or(false)
            }
            _ => self == other,
        }
    }

    /// How the kinds of tags spell a custom name that many programs use.
    pub(super) fn free(&self) -> Option<&'static FreeName> {
        match self {
            Self::Custom(name) => FreeName::of(name),
            _ => None,
        }
    }
}

impl FromStr for TagKey {
    type Err = Infallible;

    fn from_str(name: &str) -> Result<Self, Infallible> {
        Ok(Self::of_name(name))
    }
}

impl fmt::Display for TagKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match (self, self.names()) {
            (Self::Custom(name), _) => f.write_str(name),
            (_, Some(names)) => f.write_str(names.vorbis),
            _ => write!(f, "{self:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_lead_to_their_keys_and_back() {
        for names in &NAMES {
            assert_eq!(names.key.to_string().parse(), Ok(names.key.clone()));
            assert_eq!(TagKey::of_name(names.ape), names.key);
        }
        assert_eq!(TagKey::of_name("album_artist"), TagKey::AlbumArtist);
        assert!(TagKey::of_name("Mood").is_same(&TagKey::Custom("MOOD".to_owned())));
    }
}
