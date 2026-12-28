//! Fills `fuzz/corpus/` from the samples of the tests: the files themselves, and their packets for the target `decode`.

use std::{error::Error, fs, io::Cursor, path::Path};

use aldio::{
    Control, containers,
    tags::{self, Picture, TagEdit, TagKey},
};
use aldio_fuzz::decoder_input;

const FILE_TARGETS: [&str; 6] = ["read", "stream", "check", "repair", "cut", "tags"];
const MAX_FILE_BYTES: u64 = 60_000;
/// In front of the sound in MPEG-TS.
const TABLES: usize = 3;
const MAX_PACKETS: usize = 6;

fn main() -> Result<(), Box<dyn Error>> {
    let fuzz = Path::new(env!("CARGO_MANIFEST_DIR"));
    let seeds = fuzz.join("corpus");
    for target in FILE_TARGETS.iter().chain(&["decode"]) {
        fs::create_dir_all(seeds.join(target))?;
    }
    for directory in fs::read_dir(fuzz.join("../tests/corpus"))? {
        let directory = directory?;
        for file in fs::read_dir(directory.path())? {
            let path = file?.path();
            if path.extension().is_some_and(|extension| extension == "json") {
                continue;
            }
            let name = format!(
                "{}_{}",
                directory.file_name().display(),
                path.file_name().unwrap_or_default().display()
            );
            let data = fs::read(&path)?;
            if data.len() as u64 <= MAX_FILE_BYTES {
                for target in FILE_TARGETS {
                    fs::write(seeds.join(target).join(&name), &data)?;
                }
            }
            if directory.file_name().display().to_string().starts_with("mpegts") {
                let packet_bytes = if name.ends_with(".m2ts") { 192 } else { 188 };
                let without_tables = data.get(TABLES * packet_bytes..).unwrap_or_default();
                for target in FILE_TARGETS {
                    fs::write(seeds.join(target).join(format!("bare_{name}")), without_tables)?;
                }
            }
            if let Some(tagged) = with_tags(&data)? {
                fs::write(seeds.join("tags").join(format!("tagged_{name}")), tagged)?;
            }
            if let Some(input) = packets_of(&data)? {
                fs::write(seeds.join("decode").join(&name), input)?;
            }
        }
    }
    Ok(())
}

fn with_tags(data: &[u8]) -> Result<Option<Vec<u8>>, Box<dyn Error>> {
    let mut edit = TagEdit::default()
        .set(TagKey::Artist, "somebody")
        .set(TagKey::TrackNumber, "3")
        .set(TagKey::Genre, "Jazz")
        .set(TagKey::Comment, "text")
        .set(TagKey::Custom("Mood".to_owned()), "calm");
    edit.pictures = Some(vec![Picture::front(vec![7; 100])]);
    let control = Control::default();
    let Ok(plan) = tags::plan(data, &edit, &control) else {
        return Ok(None);
    };
    let mut out = Cursor::new(Vec::new());
    plan.write(data, &mut out, &control)?;
    Ok(Some(out.into_inner()))
}

fn packets_of(data: &[u8]) -> Result<Option<Vec<u8>>, Box<dyn Error>> {
    let mut demuxer = containers::open(data, &Control::default())?;
    let Some(track) = demuxer.tracks().first().cloned() else {
        return Ok(None);
    };
    let mut packets = Vec::new();
    while packets.len() < MAX_PACKETS
        && let Some(packet) = demuxer.next_packet()?
    {
        packets.push(packet.data.into_owned());
    }
    Ok(decoder_input(&track, &packets))
}
