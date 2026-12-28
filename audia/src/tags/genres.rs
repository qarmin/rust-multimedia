//! Numbers of genres in ID3v1, with the additions of Winamp; ID3v2 and MP4 use them too.

#[rustfmt::skip]
const GENRES: [&str; 192] = [
    "Blues", "Classic Rock", "Country", "Dance", "Disco", "Funk", "Grunge", "Hip-Hop", "Jazz", "Metal",
    "New Age", "Oldies", "Other", "Pop", "R&B", "Rap", "Reggae", "Rock", "Techno", "Industrial",
    "Alternative", "Ska", "Death Metal", "Pranks", "Soundtrack", "Euro-Techno", "Ambient", "Trip-Hop", "Vocal", "Jazz+Funk",
    "Fusion", "Trance", "Classical", "Instrumental", "Acid", "House", "Game", "Sound Clip", "Gospel", "Noise",
    "Alternative Rock", "Bass", "Soul", "Punk", "Space", "Meditative", "Instrumental Pop", "Instrumental Rock", "Ethnic", "Gothic",
    "Darkwave", "Techno-Industrial", "Electronic", "Pop-Folk", "Eurodance", "Dream", "Southern Rock", "Comedy", "Cult", "Gangsta",
    "Top 40", "Christian Rap", "Pop/Funk", "Jungle", "Native American", "Cabaret", "New Wave", "Psychedelic", "Rave", "Showtunes",
    "Trailer", "Lo-Fi", "Tribal", "Acid Punk", "Acid Jazz", "Polka", "Retro", "Musical", "Rock & Roll", "Hard Rock",
    "Folk", "Folk-Rock", "National Folk", "Swing", "Fast Fusion", "Bebop", "Latin", "Revival", "Celtic", "Bluegrass",
    "Avantgarde", "Gothic Rock", "Progressive Rock", "Psychedelic Rock", "Symphonic Rock", "Slow Rock", "Big Band", "Chorus", "Easy Listening", "Acoustic",
    "Humour", "Speech", "Chanson", "Opera", "Chamber Music", "Sonata", "Symphony", "Booty Bass", "Primus", "Porn Groove",
    "Satire", "Slow Jam", "Club", "Tango", "Samba", "Folklore", "Ballad", "Power Ballad", "Rhythmic Soul", "Freestyle",
    "Duet", "Punk Rock", "Drum Solo", "A Cappella", "Euro-House", "Dance Hall", "Goa", "Drum & Bass", "Club-House", "Hardcore Techno",
    "Terror", "Indie", "BritPop", "Negerpunk", "Polsk Punk", "Beat", "Christian Gangsta Rap", "Heavy Metal", "Black Metal", "Crossover",
    "Contemporary Christian", "Christian Rock", "Merengue", "Salsa", "Thrash Metal", "Anime", "Jpop", "Synthpop", "Abstract", "Art Rock",
    "Baroque", "Bhangra", "Big Beat", "Breakbeat", "Chillout", "Downtempo", "Dub", "EBM", "Eclectic", "Electro",
    "Electroclash", "Emo", "Experimental", "Garage", "Global", "IDM", "Illbient", "Industro-Goth", "Jam Band", "Krautrock",
    "Leftfield", "Lounge", "Math Rock", "New Romantic", "Nu-Breakz", "Post-Punk", "Post-Rock", "Psytrance", "Shoegaze", "Space Rock",
    "Trop Rock", "World Music", "Neoclassical", "Audiobook", "Audio Theatre", "Neue Deutsche Welle", "Podcast", "Indie Rock", "G-Funk", "Dubstep",
    "Garage Rock", "Psybient",
];

pub(super) fn genre_name(number: usize) -> Option<&'static str> {
    GENRES.get(number).copied()
}

pub(super) fn genre_number(name: &str) -> Option<u8> {
    let place = GENRES.iter().position(|genre| genre.eq_ignore_ascii_case(name))?;
    u8::try_from(place).ok()
}

/// The genres in ID3v2: a name, a number, or codes in brackets, whose last one a name behind them makes more exact.
pub(super) fn genre_texts(value: &str) -> Vec<String> {
    let name_of = |code: &str| match code {
        "RX" => Some("Remix"),
        "CR" => Some("Cover"),
        number => number.parse().ok().and_then(genre_name),
    };
    if let Some(name) = name_of(value) {
        return vec![name.to_owned()];
    }
    let mut names = Vec::new();
    let mut rest = value;
    while let Some((code, behind)) = rest.strip_prefix('(').and_then(|rest| rest.split_once(')'))
        && let Some(name) = name_of(code)
    {
        names.push(name.to_owned());
        rest = behind;
    }
    if !rest.is_empty() || names.is_empty() {
        names.pop();
        // A bracket that is part of the name is written twice.
        let is_escaped = rest.starts_with("((");
        names.push(rest.get(usize::from(is_escaped)..).unwrap_or(rest).to_owned());
    }
    names
}

#[cfg(test)]
mod tests {
    use super::genre_texts;

    #[test]
    fn genres_of_id3v2_in_all_forms() {
        for (value, names) in [
            ("17", &["Rock"][..]),
            ("(17)", &["Rock"]),
            ("(17)Rock", &["Rock"]),
            ("(17)My Rock", &["My Rock"]),
            ("(17)(20)", &["Rock", "Alternative"]),
            ("(17)(20)Grunge", &["Rock", "Grunge"]),
            ("(RX)", &["Remix"]),
            ("((Foo)", &["(Foo)"]),
            ("(255)", &["(255)"]),
            ("(live) Rock", &["(live) Rock"]),
            ("Post Rock", &["Post Rock"]),
            ("", &[""]),
        ] {
            assert_eq!(genre_texts(value), names, "{value}");
        }
    }
}
