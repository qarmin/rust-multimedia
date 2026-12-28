use super::Patches;
use crate::{
    codecs::{
        self,
        wavpack::{blocks, rewrite::wrong_bits},
    },
    containers::{Demuxer, wavpack::WavPackFile},
    error::Result,
    input::Input,
    samples::AudioBuffer,
};

/// Bits of a block to be tried, because each one means decoding a packet.
const MOST_TRIALS: usize = 16;

/// The checksum of a block tells which bits may be wrong, that of its samples which one it is.
pub(super) fn find(input: Input<'_>, start: u64) -> Result<Patches> {
    let control = input.control().clone();
    let mut demuxer = WavPackFile::open(input, start)?.demuxer;
    let [track] = demuxer.tracks.clone();
    let mut decoder = codecs::open(&track, &control)?;
    let mut samples = AudioBuffer::default();
    let mut patches = Patches::new();
    let size = demuxer.source_size();
    while let Some(mut packet) = demuxer.next_packet()? {
        control.report(packet.offset, size);
        let candidates: Vec<_> = blocks(&packet.data)
            .map_while(Result::ok)
            .flat_map(|(_, block, offset)| {
                let bits = wrong_bits(block).take(MOST_TRIALS);
                bits.map(move |(place, bit)| (offset + place, bit))
            })
            .collect();
        for (place, bit) in candidates {
            control.cancel.check()?;
            let Some(byte) = packet.data.to_mut().get_mut(place) else {
                continue;
            };
            *byte ^= bit;
            let right = *byte;
            if decoder.decode(&packet, &mut samples).is_ok() {
                patches.insert(packet.offset + place as u64, right);
                break;
            }
            if let Some(byte) = packet.data.to_mut().get_mut(place) {
                *byte ^= bit;
            }
        }
    }
    Ok(patches)
}
