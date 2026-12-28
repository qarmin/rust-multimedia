//! Fields without a [`TagKey`] of their own that programs such as `MusicBrainz` Picard write into all kinds of tags, each kind with another spelling.

use super::TagKey;

/// One field. Without a spelling of its own a kind calls it by its name.
pub(super) struct FreeName {
    /// That of Vorbis Comment, under which users see it.
    pub(super) name: &'static str,
    /// The frame that ID3v2 has for it. Those of people and of the recording are in [`super::id3_people`].
    pub(super) id3: Option<[u8; 4]>,
    /// In the free fields of ID3v2 and MP4.
    spelled: Option<&'static str>,
    ape: Option<&'static str>,
    pub(super) mp4: Option<[u8; 4]>,
    #[cfg_attr(not(feature = "asf"), expect(dead_code, reason = "a table for all kinds"))]
    pub(super) asf: Option<&'static str>,
    pub(super) info: Option<[u8; 4]>,
}

const fn free(
    name: &'static str,
    id3: Option<[u8; 4]>,
    spelled: Option<&'static str>,
    ape: Option<&'static str>,
    mp4: Option<[u8; 4]>,
    asf: Option<&'static str>,
    info: Option<[u8; 4]>,
) -> FreeName {
    FreeName {
        name,
        id3,
        spelled,
        ape,
        mp4,
        asf,
        info,
    }
}

pub(super) const ARRANGER: &str = "ARRANGER";
pub(super) const ENGINEER: &str = "ENGINEER";
pub(super) const DJ_MIXER: &str = "DJMIXER";
pub(super) const MIXER: &str = "MIXER";
pub(super) const PRODUCER: &str = "PRODUCER";
pub(super) const PERFORMER: &str = "PERFORMER";
pub(super) const ORIGINAL_DATE: &str = "ORIGINALDATE";
pub(super) const RECORDING_ID: &str = "MUSICBRAINZ_TRACKID";

#[rustfmt::skip]
static FREE_NAMES: [FreeName; 43] = [
    free("LYRICIST", Some(*b"TEXT"), None, Some("Lyricist"), None, Some("WM/Writer"), None),
    free("WRITER", None, Some("Writer"), Some("Writer"), None, None, Some(*b"IWRI")),
    free(ARRANGER, None, None, Some("Arranger"), None, None, None),
    free(ENGINEER, None, None, Some("Engineer"), None, Some("WM/Engineer"), Some(*b"IENG")),
    free(DJ_MIXER, None, None, Some("DJMixer"), None, Some("WM/DJMixer"), None),
    free(MIXER, None, None, Some("Mixer"), None, Some("WM/Mixer"), None),
    free(PRODUCER, None, None, Some("Producer"), None, Some("WM/Producer"), Some(*b"IPRO")),
    free(PERFORMER, None, None, Some("Performer"), None, None, None),
    free("REMIXER", Some(*b"TPE4"), None, Some("MixArtist"), None, Some("WM/ModifiedBy"), None),
    free("DIRECTOR", None, None, Some("Director"), Some(*b"\xa9dir"), Some("WM/Director"), None),
    free("ARTISTS", None, None, Some("Artists"), None, Some("WM/ARTISTS"), None),
    free("MOOD", Some(*b"TMOO"), None, Some("Mood"), None, Some("WM/Mood"), None),
    free("KEY", Some(*b"TKEY"), Some("initialkey"), None, None, Some("WM/InitialKey"), None),
    free("MEDIA", Some(*b"TMED"), None, Some("Media"), None, Some("WM/Media"), Some(*b"IMED")),
    free("DISCSUBTITLE", Some(*b"TSST"), None, Some("DiscSubtitle"), None, Some("WM/SetSubTitle"), None),
    free("CATALOGNUMBER", None, None, Some("CatalogNumber"), None, Some("WM/CatalogNo"), None),
    free("BARCODE", None, None, Some("Barcode"), None, Some("WM/Barcode"), None),
    free("ASIN", None, None, None, None, Some("ASIN"), None),
    free("SCRIPT", None, None, Some("Script"), None, Some("WM/Script"), None),
    free("WORK", None, None, None, Some(*b"\xa9wrk"), Some("WM/Work"), None),
    free("MOVEMENTNAME", Some(*b"MVNM"), None, None, Some(*b"\xa9mvn"), None, None),
    free("WEBSITE", Some(*b"WOAR"), None, Some("Weblink"), None, Some("WM/AuthorURL"), None),
    free("LICENSE", Some(*b"WCOP"), None, None, None, None, None),
    free(ORIGINAL_DATE, Some(*b"TDOR"), None, None, None, Some("WM/OriginalReleaseTime"), None),
    free("ORIGINALYEAR", None, None, None, None, Some("WM/OriginalReleaseYear"), None),
    free("ORIGINALALBUM", Some(*b"TOAL"), None, None, None, Some("WM/OriginalAlbumTitle"), None),
    free("ORIGINALARTIST", Some(*b"TOPE"), None, Some("Original Artist"), None, Some("WM/OriginalArtist"), None),
    free("ORIGINALFILENAME", Some(*b"TOFN"), None, None, None, Some("WM/OriginalFilename"), None),
    free("RELEASEDATE", Some(*b"TDRL"), None, None, None, None, None),
    free("RELEASECOUNTRY", None, Some("MusicBrainz Album Release Country"), None, None, Some("MusicBrainz/Album Release Country"), Some(*b"ICNT")),
    free("RELEASESTATUS", None, Some("MusicBrainz Album Status"), Some("MUSICBRAINZ_ALBUMSTATUS"), None, Some("MusicBrainz/Album Status"), None),
    free("RELEASETYPE", None, Some("MusicBrainz Album Type"), Some("MUSICBRAINZ_ALBUMTYPE"), None, Some("MusicBrainz/Album Type"), None),
    free(RECORDING_ID, None, Some("MusicBrainz Track Id"), None, None, Some("MusicBrainz/Track Id"), None),
    free("MUSICBRAINZ_RELEASETRACKID", None, Some("MusicBrainz Release Track Id"), None, None, Some("MusicBrainz/Release Track Id"), None),
    free("MUSICBRAINZ_ALBUMID", None, Some("MusicBrainz Album Id"), None, None, Some("MusicBrainz/Album Id"), None),
    free("MUSICBRAINZ_ARTISTID", None, Some("MusicBrainz Artist Id"), None, None, Some("MusicBrainz/Artist Id"), None),
    free("MUSICBRAINZ_ALBUMARTISTID", None, Some("MusicBrainz Album Artist Id"), None, None, Some("MusicBrainz/Album Artist Id"), None),
    free("MUSICBRAINZ_RELEASEGROUPID", None, Some("MusicBrainz Release Group Id"), None, None, Some("MusicBrainz/Release Group Id"), None),
    free("MUSICBRAINZ_WORKID", None, Some("MusicBrainz Work Id"), None, None, Some("MusicBrainz/Work Id"), None),
    free("MUSICBRAINZ_DISCID", None, Some("MusicBrainz Disc Id"), None, None, Some("MusicBrainz/Disc Id"), None),
    free("MUSICBRAINZ_ORIGINALALBUMID", None, Some("MusicBrainz Original Album Id"), None, None, Some("MusicBrainz/Original Album Id"), None),
    free("MUSICBRAINZ_ORIGINALARTISTID", None, Some("MusicBrainz Original Artist Id"), None, None, Some("MusicBrainz/Original Artist Id"), None),
    free("ACOUSTID_ID", None, Some("Acoustid Id"), None, None, Some("Acoustid/Id"), None),
];

/// A name without the characters that programs put between its words, in upper case.
fn plain_letters(name: &str) -> impl Iterator<Item = char> {
    name.chars()
        .filter(|letter| !matches!(letter, ' ' | '_' | '-'))
        .map(|letter| letter.to_ascii_uppercase())
}

pub(super) fn plain(name: &str) -> String {
    plain_letters(name).collect()
}

impl FreeName {
    pub(super) fn find(is_it: impl Fn(&Self) -> bool) -> Option<&'static Self> {
        FREE_NAMES.iter().find(|free| is_it(free))
    }

    fn spellings(&self) -> impl Iterator<Item = &'static str> {
        [Some(self.name), self.spelled, self.ape].into_iter().flatten()
    }

    /// The field that some program spells like this.
    pub(super) fn of(name: &str) -> Option<&'static Self> {
        Self::find(|free| free.spellings().any(|known| known.eq_ignore_ascii_case(name)))
    }

    /// The same for a name that [`plain`] made.
    pub(super) fn of_plain(plain: &str) -> Option<&'static Self> {
        Self::find(|free| free.spellings().any(|known| plain_letters(known).eq(plain.chars())))
    }

    pub(super) fn key(&self) -> TagKey {
        TagKey::Custom(self.name.to_owned())
    }

    pub(super) fn is_recording_id(&self) -> bool {
        self.name == RECORDING_ID
    }

    /// Its name in a free field of ID3v2 or MP4.
    pub(super) fn spelled(&self) -> &'static str {
        self.spelled.unwrap_or(self.name)
    }

    pub(super) fn ape(&self) -> &'static str {
        self.ape.unwrap_or(self.name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_spelling_leads_to_one_name() {
        for free in &FREE_NAMES {
            for spelling in free.spellings() {
                assert_eq!(TagKey::of_name(spelling), free.key(), "{spelling}");
                assert_eq!(FreeName::of(spelling).unwrap().name, free.name, "{spelling}");
            }
        }
        let typed = TagKey::Custom("musicbrainz album id".to_owned());
        assert!(typed.is_same(&TagKey::Custom("MUSICBRAINZ_ALBUMID".to_owned())));
        assert!(!typed.is_same(&TagKey::Custom("MUSICBRAINZ_ARTISTID".to_owned())));
    }
}
