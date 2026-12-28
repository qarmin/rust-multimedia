//! The numbers of languages that `QuickTime` had before it told them by letters.

const NAME_BYTES: usize = 4;
/// By their numbers from 0, in letters of ISO 639-2, with a space behind each.
const FIRST: &str = "\
    eng fra deu ita nld swe spa dan por nor heb jpn ara fin ell isl \
    mlt tur hrv zho urd hin tha kor lit pol hun est lav smi fao fas \
    rus zho nld gle sqi ron ces slk slv yid srp mkd bul ukr bel uzb \
    kaz aze aze hye kat ron kir tgk tuk mon mon pus kur kas snd bod \
    nep san mar ben asm guj pan ori mal kan tam tel sin mya khm lao \
    vie ind tgl msa msa amh tir orm som swa kin run nya mlg epo ";
const LATER_START: u16 = 128;
const LATER: &str = "cym eus cat lat que grn aym tat uig dzo jav ";

pub(super) fn letters_of(number: u16) -> Option<[u8; 3]> {
    let (names, index) = match number.checked_sub(LATER_START) {
        Some(index) => (LATER, index),
        None => (FIRST, number),
    };
    let (names, _) = names.as_bytes().as_chunks::<NAME_BYTES>();
    names.get(usize::from(index))?.first_chunk().copied()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_become_letters() {
        for (number, letters) in [
            (0, b"eng"),
            (25, b"pol"),
            (48, b"kaz"),
            (94, b"epo"),
            (128, b"cym"),
            (138, b"jav"),
        ] {
            assert_eq!(letters_of(number), Some(*letters), "{number}");
        }
        assert_eq!([95, 127, 139, 0x3ff].map(letters_of), [None; 4]);
        for names in [FIRST, LATER] {
            assert!(names.split_inclusive(' ').all(|name| name.len() == NAME_BYTES));
        }
    }
}
