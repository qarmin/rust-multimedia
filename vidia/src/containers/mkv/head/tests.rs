use super::{super::element::MAX_HEADER_BYTES, *};

const SAMPLE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/corpus/mkv/audio.mkv");
const MASKS: [u8; 3] = [0x01, 0x80, 0xFF];

fn sample() -> (Vec<u8>, usize) {
    let data = std::fs::read(SAMPLE).unwrap();
    let walk = Walk::new(&data, data.len());
    assert_eq!(walk.problems, 0, "{:?}", walk.first);
    (data, walk.cluster.unwrap())
}

/// The same file with empty room where the checksums were.
fn without_checksums() -> (Vec<u8>, usize) {
    let (mut data, end) = sample();
    for at in 0..end {
        if data[at..].starts_with(&[0xBF, 0x84]) {
            data[at] = 0xEC;
        }
    }
    assert_eq!(Walk::new(&data, data.len()).problems, 0);
    (data, end)
}

fn mended(data: &[u8], offset: usize, mask: u8) -> Option<Vec<u8>> {
    let mut broken = data.to_vec();
    broken[offset] ^= mask;
    mend(&broken, &Cancel::default()).map(|mended| mended.bytes)
}

fn place_of(data: &[u8], id: u32) -> Element {
    let walk = Walk::new(data, data.len());
    let elements = walk
        .places
        .iter()
        .filter_map(|place| Element::read(data, place.offset).ok());
    elements.into_iter().find(|element| element.id == id).unwrap()
}

#[test]
fn a_whole_file_is_left_alone() {
    let (data, _) = sample();
    assert!(mend(&data, &Cancel::default()).is_none());
    let (data, _) = without_checksums();
    assert!(mend(&data, &Cancel::default()).is_none());
}

#[test]
fn a_checksum_corrects_every_byte_of_the_tracks() {
    let (data, end) = sample();
    let tracks = place_of(&data, id::TRACKS);
    for offset in tracks.start + 6..tracks.end.unwrap() {
        for mask in MASKS {
            let found = mended(&data, offset, mask);
            assert!(found.is_some_and(|found| found == data[..end]), "{offset} {mask:#x}");
        }
    }
}

#[test]
fn names_and_sizes_are_corrected_without_a_checksum() {
    let (data, end) = without_checksums();
    let mut wrong = Vec::new();
    for id in [
        id::TRACKS,
        id::TRACK_ENTRY,
        id::TRACK_NUMBER,
        id::TRACK_TYPE,
        id::CODEC_ID,
        id::CODEC_PRIVATE,
        id::VIDEO,
        id::PIXEL_WIDTH,
    ] {
        let element = place_of(&data, id);
        assert!(element.start - element.offset <= MAX_HEADER_BYTES);
        for offset in element.offset..element.start {
            for mask in MASKS {
                if mended(&data, offset, mask).is_none_or(|found| found != data[..end]) {
                    wrong.push((id, offset - element.offset, mask));
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{wrong:x?}");
}

#[test]
fn elements_that_nobody_knows_belong_nowhere() {
    const UNKNOWN: u32 = 0x4D90;
    assert!(belongs(id::DURATION, id::INFO));
    assert!(!belongs(UNKNOWN, id::INFO));
    assert!(!belongs(id::DURATION, id::TRACK_ENTRY));
}
