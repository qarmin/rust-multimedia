//! AVI without its end, with broken chunks and without an index: what is whole gets a new file.

use std::{io::Cursor, ops::Range};

use audia::{
    ReaderOptions,
    check::{CheckOptions, Verdict, check},
    decode,
    repair::{ChangeKind, Outcome, RepairOptions, repair},
};

use crate::samples::{AVI, AVI_LOSSY, sample, samples};

fn sound(data: &[u8]) -> Vec<f32> {
    decode(data, &ReaderOptions::default()).unwrap().samples
}

fn repaired(data: &[u8]) -> (Vec<u8>, Vec<ChangeKind>) {
    let mut file = Cursor::new(Vec::new());
    let report = repair(data, &mut file, &RepairOptions::default()).unwrap();
    assert_eq!(report.outcome, Outcome::Repaired);
    let kinds = report.changes.listed().iter().map(|change| change.kind).collect();
    (file.into_inner(), kinds)
}

fn find(data: &[u8], id: [u8; 4]) -> Vec<usize> {
    let found = data.windows(4).enumerate().filter(|(_, four)| *four == id);
    found.map(|(place, _)| place).collect()
}

/// Without the entries of the index, which have the same name.
fn sound_chunks(data: &[u8]) -> Vec<usize> {
    find(&data[..find(data, *b"idx1")[0]], *b"00wb")
}

fn size_at(data: &[u8], place: usize) -> usize {
    u32::from_le_bytes(data[place..place + 4].try_into().unwrap()) as usize
}

fn assert_whole(data: &[u8], what: &str) {
    let report = check(data, &CheckOptions::default()).unwrap();
    assert_eq!(
        report.verdict,
        Verdict::Intact,
        "{what}: {:?}",
        report.problems.listed()
    );
    assert_eq!(size_at(data, 4), data.len() - 8, "{what}");
    let (index, movie) = (find(data, *b"idx1")[0], find(data, *b"movi")[0]);
    let entries = size_at(data, index + 4) / 16;
    assert!(entries > 0);
    for entry in 0..entries {
        let entry = &data[index + 8 + entry * 16..][..16];
        let place = movie + size_at(entry, 8);
        assert_eq!(data[place..place + 4], entry[..4], "{what}");
        assert_eq!(data[place + 4..place + 8], entry[12..], "{what}");
    }
}

#[test]
fn a_file_without_its_end_gets_a_new_index() {
    for sample in [AVI, AVI_LOSSY].into_iter().flat_map(samples) {
        let whole = sound(&sample.data);
        let (file, kinds) = repaired(&sample.data[..sample.data.len() * 5 / 6]);
        assert_whole(&file, &sample.name);
        assert_eq!(kinds.last(), Some(&ChangeKind::TablesRewritten), "{}", sample.name);
        let found = sound(&file);
        assert!(found.len() > whole.len() / 3, "{}", sample.name);
        let same = found.len().min(whole.len()) / 2;
        assert!(found[..same] == whole[..same], "{}", sample.name);
    }
}

#[test]
fn a_broken_chunk_in_front_of_the_sound_costs_nothing() {
    for sample in [AVI, AVI_LOSSY].into_iter().flat_map(samples) {
        let movie = find(&sample.data, *b"movi")[0] - 8;
        let filler = *find(&sample.data[..movie], *b"JUNK").last().unwrap();
        let mut overwritten = sample.data.clone();
        overwritten[filler..filler + 8].fill(0xff);
        let mut shortened = sample.data.clone();
        shortened.drain(filler + 20..filler + 120);
        // In a filler of the descriptions, so that these reach into the sound.
        let mut swallowed = sample.data.clone();
        let inner = find(&sample.data[..filler], *b"JUNK")[0];
        swallowed.drain(inner + 20..inner + 1100);
        for damaged in [overwritten, shortened, swallowed] {
            let (file, _) = repaired(&damaged);
            assert_whole(&file, &sample.name);
            assert!(sound(&file) == sound(&sample.data), "{}", sample.name);
        }
    }
}

/// The chunks of a file once more in a second part, as programs write long files.
fn in_two_parts(file: &[u8]) -> Vec<u8> {
    let movie = find(file, *b"movi")[0];
    let list = &file[movie - 8..movie + size_at(file, movie - 4)];
    let mut data = file.to_vec();
    data.extend(b"RIFF");
    data.extend((list.len() as u32 + 4).to_le_bytes());
    data.extend(b"AVIX");
    data.extend(list);
    data
}

#[test]
fn parts_of_a_long_file_become_one() {
    let sample = samples(AVI)
        .into_iter()
        .find(|sample| sample.name == "pcm.avi")
        .unwrap();
    let whole = in_two_parts(&sample.data);
    let expected = sound(&sample.data).repeat(2);
    assert!(sound(&whole) == expected, "the sound differs");
    let filler = *find(&whole[..find(&whole, *b"movi")[0]], *b"JUNK").last().unwrap();
    let mut overwritten = whole.clone();
    overwritten[filler..filler + 8].fill(0xff);
    let (file, _) = repaired(&overwritten);
    assert_whole(&file, "two parts");
    assert!(find(&file, *b"AVIX").is_empty());
    assert!(sound(&file) == expected, "the sound differs");
    let (file, _) = repaired(&whole[..whole.len() - sample.data.len() / 4]);
    assert_whole(&file, "two parts without their end");
    let found = sound(&file);
    assert!(found.len() > expected.len() / 2 && expected.starts_with(&found));
}

#[test]
fn a_menu_behind_a_file_that_lost_bytes_stays() {
    const MENU: &[u8] = b"RIFF\x0c\0\0\0menuDMNU\0\0\0\0";
    for sample in [AVI, AVI_LOSSY].into_iter().flat_map(samples) {
        let place = sample.data.len() / 2;
        let damaged = [&sample.data[..place], &sample.data[place + 100..], MENU].concat();
        let (file, kinds) = repaired(&damaged);
        assert!(kinds.contains(&ChangeKind::SizesCorrected), "{}", sample.name);
        let new = file.strip_suffix(MENU).expect(&sample.name);
        assert_whole(new, &sample.name);
        assert!(sound(&file) == sound(new), "{}", sample.name);
    }
}

#[test]
fn a_broken_header_of_the_list_with_sound_costs_nothing() {
    for sample in [AVI, AVI_LOSSY].into_iter().flat_map(samples) {
        let list = find(&sample.data, *b"movi")[0] - 8;
        let changed = |place: Range<usize>, value: u8| {
            let mut data = sample.data.clone();
            data[place].fill(value);
            data
        };
        for damaged in [
            changed(list + 1..list + 2, b'X'),
            changed(list + 9..list + 10, b'X'),
            changed(list..list + 12, 0),
        ] {
            let verdict = check(&*damaged, &CheckOptions::default()).unwrap().verdict;
            assert_eq!(verdict, Verdict::Damaged, "{}", sample.name);
            assert!(sound(&damaged) == sound(&sample.data), "{}", sample.name);
            let (file, _) = repaired(&damaged);
            assert_whole(&file, &sample.name);
            assert!(sound(&file) == sound(&sample.data), "{}", sample.name);
        }
    }
}

#[test]
fn a_broken_chunk_becomes_silent_or_is_left_out() {
    let sample = samples(AVI_LOSSY)
        .into_iter()
        .find(|sample| sample.name == "ac3.avi")
        .unwrap();
    let mut damaged = sample.data.clone();
    let chunks = find(&damaged, *b"00wb");
    damaged[chunks[5]..chunks[5] + 8].fill(0xff);
    let (file, kinds) = repaired(&damaged);
    assert_whole(&file, "a chunk without its header");
    assert_eq!(
        kinds,
        [
            ChangeKind::ForeignBytesRemoved,
            ChangeKind::TablesRewritten,
            ChangeKind::Silenced
        ]
    );
    assert_eq!(sound(&file).len(), sound(&sample.data).len());

    // Nothing else than the index tells that something was there.
    let index = find(&damaged, *b"idx1")[0];
    damaged[index..index + 4].copy_from_slice(b"JUNK");
    let (file, kinds) = repaired(&damaged);
    assert_whole(&file, "a chunk without its header and no index");
    assert_eq!(kinds, [ChangeKind::Removed, ChangeKind::TablesRewritten]);
    assert!(sound(&file).len() < sound(&sample.data).len());
}

#[test]
fn damaged_packets_in_whole_chunks_become_silent() {
    /// Of the body of a chunk. AC-3 and ADTS keep their headers, so that the frame is still found.
    const PACKET: Range<usize> = 8..8 + 200;
    const BEHIND_HEADER: Range<usize> = 8 + 7..8 + 200;
    /// All that describes the sound of a frame of MPEG-2 with one channel.
    const DESCRIPTION: Range<usize> = 8 + 4..8 + 4 + 9;
    /// Packets until the sound is the same again. What HE-AAC makes of one channel fades out slowly.
    const FEW: usize = 4;
    const ALL: usize = 100;
    for (name, damage, most_changed) in [
        ("ac3.avi", BEHIND_HEADER, FEW),
        ("aac.avi", PACKET, FEW),
        ("mp3.avi", DESCRIPTION, FEW),
        ("he_v2.avi", BEHIND_HEADER, ALL),
    ] {
        let sample = samples(AVI_LOSSY)
            .into_iter()
            .find(|sample| sample.name == name)
            .unwrap();
        let whole = sound(&sample.data);
        let chunks = sound_chunks(&sample.data);
        let chunk = chunks[chunks.len() / 2];
        let mut damaged = sample.data.clone();
        damaged[chunk + damage.start..chunk + damage.end].fill(0xff);
        assert_eq!(
            check(damaged.as_slice(), &CheckOptions::default()).unwrap().verdict,
            Verdict::Damaged,
            "{name}"
        );
        let (file, kinds) = repaired(&damaged);
        assert_whole(&file, name);
        assert_eq!(kinds, [ChangeKind::Silenced], "{name}");
        assert_eq!(file.len(), sample.data.len(), "{name}");
        let found = sound(&file);
        assert_eq!(found.len(), whole.len(), "{name}");
        let packet = whole.len() / chunks.len();
        let changed: Vec<usize> = (0..whole.len())
            .filter(|&at| found[at].to_bits() != whole[at].to_bits())
            .collect();
        let (first, last) = (changed[0], changed[changed.len() - 1]);
        assert!(last - first < packet * most_changed, "{name}: {first} to {last}");
    }
}

#[test]
fn damaged_packets_become_silent_when_a_chunk_is_left_out() {
    const LOST: usize = 2;
    const HEADER_BYTES: usize = 8;
    /// AC-3 keeps its header, so that the frame is still found.
    const DAMAGE: Range<usize> = HEADER_BYTES + 7..HEADER_BYTES + 200;
    let sample = samples(AVI_LOSSY)
        .into_iter()
        .find(|sample| sample.name == "ac3.avi")
        .unwrap();
    let chunks = sound_chunks(&sample.data);
    let without_chunk = |mut data: Vec<u8>| {
        data[chunks[LOST]..chunks[LOST] + HEADER_BYTES].fill(0xff);
        data
    };
    let (left, _) = repaired(&without_chunk(sample.data.clone()));
    let mut damaged = without_chunk(sample.data);
    let packet = chunks[5];
    damaged[packet + DAMAGE.start..packet + DAMAGE.end].fill(0xff);
    let (file, kinds) = repaired(&damaged);
    assert_whole(&file, "a chunk without its header and a damaged packet");
    assert_eq!(
        kinds,
        [
            ChangeKind::Silenced,
            ChangeKind::ForeignBytesRemoved,
            ChangeKind::TablesRewritten,
            ChangeKind::Silenced
        ]
    );
    assert_eq!(file.len(), left.len());
    let (found, whole) = (sound(&file), sound(&left));
    assert_eq!(found.len(), whole.len());
    let packet = whole.len() / chunks.len();
    assert!(found[..packet * 3] == whole[..packet * 3], "the sound differs");
    assert!(found[packet * 3..] != whole[packet * 3..], "the sound differs");
}

#[test]
fn a_damaged_frame_in_two_chunks_becomes_silent() {
    const HEADER_BYTES: usize = 8;
    /// Of the second chunk, which now ends in the middle of its frame.
    const LEFT_BYTES: usize = 1000;
    let sample = samples(AVI_LOSSY)
        .into_iter()
        .find(|sample| sample.name == "ac3.avi")
        .unwrap();
    let whole = sound(&sample.data);
    let place = find(&sample.data, *b"00wb")[1];
    let size = size_at(&sample.data, place + 4);
    let mut data = sample.data;
    data[place + 4..place + 8].copy_from_slice(&(LEFT_BYTES as u32).to_le_bytes());
    let second = [&b"00wb"[..], &((size - LEFT_BYTES) as u32).to_le_bytes()].concat();
    let border = place + HEADER_BYTES + LEFT_BYTES;
    data.splice(border..border, second);
    for field in [4, find(&data, *b"movi")[0] - 4] {
        let grown = size_at(&data, field) + HEADER_BYTES;
        data[field..field + 4].copy_from_slice(&(grown as u32).to_le_bytes());
    }
    assert!(sound(&data) == whole, "the sound differs");

    data[border + HEADER_BYTES..border + HEADER_BYTES + 200].fill(0xff);
    let (file, kinds) = repaired(&data);
    assert_eq!(kinds, [ChangeKind::Silenced]);
    assert_eq!(file.len(), data.len());
    assert_eq!(find(&file, *b"00wb"), find(&data, *b"00wb"));
    let found = sound(&file);
    assert_eq!(found.len(), whole.len());
    assert!(found != whole, "the sound differs");
}

/// The index at the end lists chunks that are gone, so what follows keeps its time.
#[test]
fn chunks_that_only_the_index_knows_become_silent() {
    /// AC-3 fills quiet lines with noise that depends on what was decoded before.
    const MOST_NOISE: f32 = 1e-3;
    for sample in [AVI, AVI_LOSSY].into_iter().flat_map(samples) {
        let chunks = sound_chunks(&sample.data);
        if chunks.len() < 9 {
            continue;
        }
        let whole = sound(&sample.data);
        // From the middle of one chunk into the middle of another one.
        let mut damaged = sample.data.clone();
        damaged.drain(chunks[3] + 30..chunks[5] + 50);
        let (file, kinds) = repaired(&damaged);
        assert_whole(&file, &sample.name);
        assert!(kinds.contains(&ChangeKind::Silenced), "{}: {kinds:?}", sample.name);
        let found = sound(&file);
        assert_eq!(found.len(), whole.len(), "{}", sample.name);
        let end = whole.len() / 5;
        let ends_the_same = |found: &[f32]| {
            // What HE-AAC makes of one channel fades out slowly.
            if sample.name == "he_v2.avi" {
                return true;
            }
            let pairs = found.iter().zip(&whole).skip(whole.len() - end);
            pairs.fold(0_f32, |most, (one, other)| most.max((one - other).abs())) < MOST_NOISE
        };
        assert!(ends_the_same(&found), "{}", sample.name);
        let mut reader = audia::AudioReader::new(&*damaged, &ReaderOptions::default()).unwrap();
        let mut played = Vec::new();
        while let Some(block) = reader.next_block().unwrap() {
            played.extend_from_slice(block.samples);
        }
        assert_eq!(played.len(), whole.len(), "{}", sample.name);
        assert!(ends_the_same(&played), "{}", sample.name);
    }
}

/// The sound of a file in chunks of another length, which counts bytes in its header as most old programs do.
fn in_chunks_of(file: &[u8], bytes: usize) -> Vec<u8> {
    const FORMAT_RATE: usize = 8 + 8;
    const SCALE: usize = 8 + 20;
    const LENGTH: usize = 8 + 32;
    const UNIT_BYTES: usize = 8 + 44;
    const IS_KEY: u32 = 0x10;
    let movie = find(file, *b"movi")[0];
    let bodies = sound_chunks(file)
        .into_iter()
        .map(|place| &file[place + 8..place + 8 + size_at(file, place + 4)]);
    let stream = bodies.collect::<Vec<_>>().concat();
    let mut data = file[..movie + 4].to_vec();
    let (header, format) = (find(file, *b"strh")[0], find(file, *b"strf")[0]);
    let rate = size_at(file, format + FORMAT_RATE);
    for (place, value) in [(SCALE, 1), (SCALE + 4, rate), (LENGTH, stream.len()), (UNIT_BYTES, 1)] {
        data[header + place..header + place + 4].copy_from_slice(&(value as u32).to_le_bytes());
    }
    let mut index = Vec::new();
    for chunk in stream.chunks(bytes) {
        let place = data.len() - movie;
        index.extend(b"00wb");
        for number in [IS_KEY, place as u32, chunk.len() as u32] {
            index.extend(number.to_le_bytes());
        }
        data.extend(b"00wb");
        data.extend((chunk.len() as u32).to_le_bytes());
        data.extend(chunk);
        data.resize(data.len().next_multiple_of(2), 0);
    }
    let list = (data.len() - movie) as u32;
    data[movie - 4..movie].copy_from_slice(&list.to_le_bytes());
    data.extend(b"idx1");
    data.extend((index.len() as u32).to_le_bytes());
    data.extend(index);
    let size = data.len() as u32 - 8;
    data[4..8].copy_from_slice(&size.to_le_bytes());
    data
}

#[test]
fn frames_that_go_on_in_the_next_chunk_keep_their_time() {
    const CHUNK_BYTES: usize = 130;
    let sample = samples(AVI_LOSSY)
        .into_iter()
        .find(|sample| sample.name == "mp3.avi")
        .unwrap();
    let whole = sound(&sample.data);
    let file = in_chunks_of(&sample.data, CHUNK_BYTES);
    assert_whole(&file, "other chunks");
    assert!(sound(&file) == whole, "the sound differs");
    let chunks = sound_chunks(&file);
    let mut without_header = file.clone();
    without_header[chunks[4]..chunks[4] + 8].fill(0);
    let mut over_border = file.clone();
    over_border[chunks[4] - 60..chunks[4] + 60].fill(0);
    let mut few_lost = file.clone();
    few_lost.drain(chunks[3] + 60..chunks[3] + 110);
    let mut many_lost = file;
    many_lost.drain(chunks[3] + 60..chunks[5] + 40);
    for (name, damaged) in [
        ("no header", without_header),
        ("zeros", over_border),
        ("50 bytes", few_lost),
        ("a chunk", many_lost),
    ] {
        let (new, kinds) = repaired(&damaged);
        assert_whole(&new, name);
        assert!(kinds.contains(&ChangeKind::Silenced), "{name}: {kinds:?}");
        let found = sound(&new);
        assert_eq!(found.len(), whole.len(), "{name}");
        let changed = found
            .iter()
            .zip(&whole)
            .filter(|(one, other)| one.to_bits() != other.to_bits());
        assert!(changed.count() < whole.len() / 2, "{name}");
        let end = whole.len() * 3 / 4;
        assert!(found[end..] == whole[end..], "{name}: the end moved");
    }
}

/// The same file with the index of long files, which stands in front of the chunks that it lists.
fn with_part_index(file: &[u8]) -> Vec<u8> {
    const LEAD: [u8; 4] = [2, 0, 0, 1];
    const LEAD_BYTES: usize = 24;
    const ENTRY_BYTES: usize = 8;
    let (movie, end) = (find(file, *b"movi")[0] + 4, find(file, *b"idx1")[0]);
    let chunks = sound_chunks(file);
    let index_bytes = LEAD_BYTES + chunks.len() * ENTRY_BYTES;
    // Everything moves by the header and the body of the index.
    let moved = 8 + index_bytes;
    let mut data = file[..movie].to_vec();
    data.extend(b"ix00");
    data.extend((index_bytes as u32).to_le_bytes());
    data.extend(LEAD);
    data.extend((chunks.len() as u32).to_le_bytes());
    data.extend(b"00wb");
    data.extend((moved as u64).to_le_bytes());
    data.extend([0; 4]);
    for &chunk in &chunks {
        data.extend(((chunk + 8) as u32).to_le_bytes());
        data.extend((size_at(file, chunk + 4) as u32).to_le_bytes());
    }
    data.extend(&file[movie..end]);
    let sizes = [(4, data.len() - 8), (movie - 8, data.len() - movie + 4)];
    for (place, size) in sizes {
        data[place..place + 4].copy_from_slice(&(size as u32).to_le_bytes());
    }
    data
}

#[test]
fn indexes_of_parts_tell_what_is_lost() {
    const CHUNK_BYTES: usize = 130;
    let sample = samples(AVI_LOSSY)
        .into_iter()
        .find(|sample| sample.name == "mp3.avi")
        .unwrap();
    let whole = sound(&sample.data);
    let file = with_part_index(&in_chunks_of(&sample.data, CHUNK_BYTES));
    let report = check(file.as_slice(), &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems.listed());
    let chunks = find(&file, *b"00wb")[1..].to_vec();
    let mut damaged = file;
    damaged.drain(chunks[3] + 60..chunks[5] + 40);
    let (new, _) = repaired(&damaged);
    assert_whole(&new, "a lost chunk");
    let found = sound(&new);
    assert_eq!(found.len(), whole.len());
    let end = whole.len() * 3 / 4;
    assert!(found[end..] == whole[end..], "the end moved");
    let cut = sound(&damaged[..chunks[10]]);
    assert!(
        cut.len() < whole.len(),
        "a cut off file is not filled up: {} of {}",
        cut.len(),
        whole.len()
    );
}

#[test]
fn zeros_in_front_of_mp3_are_silence() {
    const SILENT: usize = 5;
    let sample = samples(AVI_LOSSY)
        .into_iter()
        .find(|sample| sample.name == "mp3.avi")
        .unwrap();
    let whole = sound(&sample.data);
    let chunks = sound_chunks(&sample.data);
    let mut data = sample.data.clone();
    for &chunk in &chunks[..SILENT] {
        let bytes = size_at(&data, chunk + 4);
        data[chunk + 8..][..bytes].fill(0);
    }
    assert_whole(&data, "zeros");
    let found = sound(&data);
    // Frames of MPEG-2 with one channel.
    let silent = SILENT * 576;
    assert_eq!(sample.number("channels"), 1);
    assert_eq!(found.len(), whole.len());
    assert!(found[..silent].iter().all(|&sample| sample == 0.0));
    // The first frame borrows from the lost ones and fades in.
    let settled = silent + 4 * 576;
    assert_eq!(found[settled..], whole[settled..]);

    // They stay when something behind them is repaired.
    let chunk = chunks[SILENT + 8];
    let mut damaged = data.clone();
    damaged[chunk..][..8].fill(0xff);
    for (what, file) in [
        ("damage", &damaged[..]),
        ("no end", &data[..chunks[chunks.len() - 3] + 20]),
    ] {
        let (new, _) = repaired(file);
        assert_whole(&new, what);
        let new = sound(&new);
        let same = settled + 2 * 576;
        assert!(new[..same] == found[..same], "{what}");
    }
}

#[test]
fn cameras_of_samsung_write_another_form() {
    const FORM_END: usize = 11;
    let mut data = samples(AVI)[0].data.clone();
    assert_eq!(data[FORM_END], b' ');
    data[FORM_END] = 0x19;
    let report = check(&data[..], &CheckOptions::default()).unwrap();
    assert_eq!(report.verdict, Verdict::Intact, "{:?}", report.problems.listed());
}

/// A file without its last bytes that lists a stream of pictures next to its sound, whose size of the units is no size, as some programs leave it.
fn beside_pictures(has_pictures: bool) -> Vec<u8> {
    const LENGTH: usize = 32;
    const UNIT_BYTES: usize = 44;
    const HEADER: usize = 56;
    let chunk = |id: &[u8], body: &[u8]| [id, &(body.len() as u32).to_le_bytes(), body].concat();
    let old = sample(AVI, "pcm.avi").data;
    let format = find(&old, *b"strf")[0];
    let sound = &old[find(&old, *b"strh")[0]..format + 8 + size_at(&old, format + 4)];
    let mut header = b"vids".to_vec();
    header.resize(HEADER, 0);
    header[LENGTH..][..4].copy_from_slice(&900_u32.to_le_bytes());
    header[UNIT_BYTES..][..4].copy_from_slice(&u32::MAX.to_le_bytes());
    let pictures = [chunk(b"strh", &header), chunk(b"strf", &[0; 40])].concat();
    let list = |name: &[u8], body: &[u8]| chunk(b"LIST", &[name, body].concat());
    let streams = [list(b"strl", sound), list(b"strl", &pictures)].concat();
    let descriptions = list(b"hdrl", &[chunk(b"avih", &[0; 56]), streams].concat());
    let picture = if has_pictures {
        chunk(b"01dc", &[7; 100])
    } else {
        Vec::new()
    };
    let movie = [chunk(b"00wb", &[0; 4096]), picture].concat().repeat(20);
    let mut file = chunk(
        b"RIFF",
        &[b"AVI ".to_vec(), descriptions, list(b"movi", &movie)].concat(),
    );
    file.truncate(file.len() - 1000);
    file
}

#[test]
fn a_repaired_file_with_pictures_tells_its_length() {
    let (file, _) = repaired(&beside_pictures(true));
    assert_whole(&file, "with pictures");
    let pictures = find(&file, *b"vids")[0];
    assert_eq!(size_at(&file, pictures + 32), 19);
    let (file, _) = repaired(&beside_pictures(false));
    assert_whole(&file, "without");
}

#[test]
fn a_first_frame_that_describes_the_sound_tells_its_new_length() {
    const SAMPLES: u32 = 1152;
    const RATE: u32 = 44_100;
    const FRAME_BYTES: usize = 417;
    const NAME: usize = 36;
    const HEADER: [u8; 4] = [0xFF, 0xFB, 0x90, 0x40];
    const COUNT: usize = 100;
    let chunk = |id: &[u8], body: &[u8]| {
        let mut chunk = [id, &(body.len() as u32).to_le_bytes(), body].concat();
        chunk.resize(chunk.len().next_multiple_of(2), 0);
        chunk
    };
    let list = |name: &[u8], body: &[u8]| chunk(b"LIST", &[name, body].concat());
    let mut header = [b"auds".to_vec(), vec![0; 52]].concat();
    for (place, value) in [(20, SAMPLES), (24, RATE), (32, COUNT as u32 + 2)] {
        header[place..place + 4].copy_from_slice(&value.to_le_bytes());
    }
    let mut format = [0x55, 0, 2, 0].to_vec();
    format.extend(RATE.to_le_bytes());
    format.extend([0x80, 0x3E, 0, 0, (SAMPLES & 0xFF) as u8, (SAMPLES >> 8) as u8, 0, 0]);
    let stream = [chunk(b"strh", &header), chunk(b"strf", &format)].concat();
    let descriptions = [chunk(b"avih", &[0; 56]), list(b"strl", &stream)].concat();
    let silent = [&HEADER[..], &[0; FRAME_BYTES - 4]].concat();
    let mut description = silent.clone();
    description[NAME..NAME + 4].copy_from_slice(b"Xing");
    description[NAME + 7] = 1;
    description[NAME + 8..NAME + 12].copy_from_slice(&(COUNT as u32).to_be_bytes());
    let movie = [
        chunk(b"00wb", &[0; 1152]),
        chunk(b"00wb", &description),
        chunk(b"00wb", &silent).repeat(COUNT),
    ]
    .concat();
    let parts = [b"AVI ".to_vec(), list(b"hdrl", &descriptions), list(b"movi", &movie)];
    let mut file = chunk(b"RIFF", &parts.concat());
    file.truncate(file.len() / 2);
    let (file, _) = repaired(&file);
    let place = find(&file, *b"Xing")[0];
    let told = u32::from_be_bytes(file[place + 8..place + 12].try_into().unwrap());
    assert_eq!(told as usize, sound_chunks(&file).len() - 2);
}
