//! Sound that goes on through damage.

use std::ops::Range;

use aldio::{
    AudioReader, Control, Error, ReaderOptions,
    codecs::{self, Decoder},
    containers, decode,
    media::{Packet, Track},
    samples::AudioBuffer,
};

use crate::{mpeg_damage::frames, samples::samples};

const FRAME: usize = 512;
const CHANNELS: usize = 2;
const LOST: usize = 3;
/// Samples of one channel in which the sound goes over to the one behind the gap, 5 ms.
const BLEND: usize = 80;

/// A FLAC file of 16 kHz in which one frame of 32 ms is damaged.
fn damaged() -> Vec<u8> {
    let samples = samples("flac");
    let sample = samples
        .iter()
        .find(|sample| sample.name == "s16_mid_side.flac")
        .unwrap();
    let mut file = sample.data.clone();
    let lost = frames(&file)[LOST].clone();
    file[lost.start + lost.len() / 2] ^= 0x10;
    file
}

fn concealing() -> ReaderOptions {
    ReaderOptions {
        conceal: true,
        ..ReaderOptions::default()
    }
}

#[test]
fn only_the_gap_changes() {
    let file = damaged();
    let plain = decode::<i16>(file.as_slice(), &ReaderOptions::default()).unwrap();
    let concealed = decode::<i16>(file.as_slice(), &concealing()).unwrap();
    assert_eq!(concealed.problems.listed(), plain.problems.listed());
    assert!(concealed.problems.has_damage());
    assert_eq!(concealed.samples.len(), plain.samples.len());

    let gap = LOST * FRAME * CHANNELS..(LOST + 1) * FRAME * CHANNELS;
    assert!(plain.samples[gap.clone()].iter().all(|&sample| sample == 0));
    assert!(concealed.samples[gap.clone()].iter().any(|&sample| sample != 0));
    assert_eq!(concealed.samples[..gap.start], plain.samples[..gap.start]);
    let behind = gap.end + BLEND * CHANNELS;
    assert_eq!(concealed.samples[behind..], plain.samples[behind..]);
}

#[test]
fn native_samples_stay_silent() {
    let file = damaged();
    let native = |options: &ReaderOptions| {
        let mut reader = AudioReader::new(file.as_slice(), options).unwrap();
        let mut bytes = Vec::new();
        while let Some(block) = reader.next_native().unwrap() {
            block.samples.write_bytes(&mut bytes);
        }
        bytes
    };
    assert_eq!(native(&concealing()), native(&ReaderOptions::default()));
}

#[test]
fn another_sample_rate_gets_the_same_sound() {
    let file = damaged();
    let options = ReaderOptions {
        sample_rate: Some(16_000),
        ..concealing()
    };
    let same = decode::<f32>(file.as_slice(), &options).unwrap();
    let plain = decode::<f32>(file.as_slice(), &concealing()).unwrap();
    assert_eq!(same.samples, plain.samples);
}

/// Opus whose packets have copies of the ones before them.
const WITH_COPIES: &str = "wide_redundant.opus";
/// Packets of 20 ms.
const PACKET: usize = 960;
/// Samples that are cut off at the start of the file.
const DELAY: usize = 312;

/// Damages one packet.
struct Losing {
    decoder: Box<dyn Decoder>,
    lost: usize,
    next: usize,
}

impl Decoder for Losing {
    fn decode(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> aldio::Result<()> {
        self.next += 1;
        if self.next == self.lost + 1 {
            return Err(Error::damaged("a lost packet", packet.offset));
        }
        self.decoder.decode(packet, out)
    }

    fn recover(&mut self, packet: &Packet<'_>, out: &mut AudioBuffer) -> aldio::Result<bool> {
        self.decoder.recover(packet, out)
    }

    fn reset(&mut self) {
        self.decoder.reset();
    }

    fn preroll(&self) -> u32 {
        self.decoder.preroll()
    }
}

fn opus() -> Vec<u8> {
    let sample = samples("opus").into_iter().find(|sample| sample.name == WITH_COPIES);
    sample.unwrap().data
}

fn losing<'a>(file: &'a [u8], lost: usize, options: &ReaderOptions) -> AudioReader<'a> {
    let demuxer = containers::open(file, &Control::default()).unwrap();
    let make = move |track: &Track| -> aldio::Result<Box<dyn Decoder>> {
        Ok(Box::new(Losing {
            decoder: codecs::open(track, &Control::default())?,
            lost,
            next: 0,
        }))
    };
    AudioReader::with_decoders(demuxer, make, options).unwrap()
}

fn sound(mut reader: AudioReader<'_>) -> Vec<f32> {
    let mut samples = Vec::new();
    while let Some(block) = reader.next_block().unwrap() {
        assert_eq!(block.position, samples.len() as u64);
        samples.extend_from_slice(block.samples);
    }
    assert_eq!(reader.problems().count(), 1);
    samples
}

fn place_of(packet: usize) -> Range<usize> {
    let start = packet * PACKET - DELAY;
    start..start + PACKET
}

fn energy(samples: impl Iterator<Item = f32>) -> f32 {
    samples.map(|sample| sample * sample).sum::<f32>()
}

#[test]
fn copies_of_lost_packets_are_played() {
    let file = opus();
    let whole = decode::<f32>(file.as_slice(), &ReaderOptions::default())
        .unwrap()
        .samples;
    for lost in [3, 8, 14] {
        let silent = sound(losing(&file, lost, &ReaderOptions::default()));
        let found = sound(losing(&file, lost, &concealing()));
        assert_eq!((silent.len(), found.len()), (whole.len(), whole.len()));
        let gap = place_of(lost);
        assert!(silent[gap.clone()].iter().all(|&sample| sample == 0.0));
        assert_eq!(found[..gap.start], whole[..gap.start]);
        let signal = energy(whole[gap.clone()].iter().copied());
        let noise = energy(whole[gap.clone()].iter().zip(&found[gap]).map(|(a, b)| a - b));
        // libopus reaches 24 to 28 dB in these places.
        assert!(noise < 0.03 * signal, "packet {lost}: {noise} next to {signal}");
    }
}

#[test]
fn native_samples_have_no_copies() {
    let file = opus();
    let mut reader = losing(&file, 8, &concealing());
    let mut samples = Vec::<f32>::new();
    while let Some(block) = reader.next_native().unwrap() {
        block.samples.interleave(&mut samples);
    }
    assert!(samples[place_of(8)].iter().all(|&sample| sample == 0.0));
}

#[test]
fn a_loss_at_the_end_keeps_the_length() {
    let file = opus();
    let whole = decode::<f32>(file.as_slice(), &ReaderOptions::default())
        .unwrap()
        .samples;
    let packets = (whole.len() + DELAY).div_ceil(PACKET);
    let found = sound(losing(&file, packets - 1, &concealing()));
    assert_eq!(found.len(), whole.len());
}
