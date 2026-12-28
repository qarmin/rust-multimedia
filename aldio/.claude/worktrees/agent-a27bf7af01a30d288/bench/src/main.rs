//! Decodes files with aldio and with Symphonia from memory and prints a table of how long it took.

use std::{
    error::Error,
    io::Cursor,
    path::Path,
    time::{Duration, Instant},
};

use aldio::{AudioReader, ReaderOptions};
use symphonia::core::{
    codecs::{CodecParameters, audio::AudioDecoderOptions},
    formats::{FormatOptions, TrackType, probe::Hint},
    io::MediaSourceStream,
    meta::MetadataOptions,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// The fastest run counts, because everything else on the machine only makes it slower.
const RUNS: usize = 15;

/// What a decoder made of a file.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Decoded {
    samples: usize,
    rate: u32,
    channels: usize,
}

impl Decoded {
    fn length(self) -> f64 {
        self.samples as f64 / self.channels as f64 / f64::from(self.rate)
    }
}

fn with_aldio(data: &[u8]) -> Result<Decoded> {
    let mut reader = AudioReader::new(data, &ReaderOptions::default())?;
    let mut decoded = Decoded {
        samples: 0,
        rate: 0,
        channels: 0,
    };
    while let Some(block) = reader.next_block()? {
        decoded.samples += std::hint::black_box(block.samples).len();
        decoded.rate = block.spec.sample_rate;
        decoded.channels = usize::from(block.spec.channels.count());
    }
    Ok(decoded)
}

fn with_symphonia(data: &[u8]) -> Result<Decoded> {
    let stream = MediaSourceStream::new(Box::new(Cursor::new(data.to_vec())), Default::default());
    let mut format = symphonia::default::get_probe().probe(
        &Hint::new(),
        stream,
        FormatOptions::default(),
        MetadataOptions::default(),
    )?;
    let track = format.default_track(TrackType::Audio).ok_or("no track")?;
    let id = track.id;
    let Some(CodecParameters::Audio(parameters)) = &track.codec_params else {
        return Err("no codec".into());
    };
    let mut decoder =
        symphonia::default::get_codecs().make_audio_decoder(parameters, &AudioDecoderOptions::default())?;
    let mut interleaved = Vec::<f32>::new();
    let mut decoded = Decoded {
        samples: 0,
        rate: 0,
        channels: 0,
    };
    while let Some(packet) = format.next_packet()? {
        if packet.track_id != id {
            continue;
        }
        let block = decoder.decode(&packet)?;
        block.copy_to_vec_interleaved(&mut interleaved);
        decoded.samples += std::hint::black_box(&interleaved).len();
        decoded.rate = block.spec().rate();
        decoded.channels = block.spec().channels().count();
    }
    Ok(decoded)
}

fn time(decode: fn(&[u8]) -> Result<Decoded>, data: &[u8], best: &mut Duration) -> Result<Decoded> {
    let start = Instant::now();
    let decoded = decode(data)?;
    *best = start.elapsed().min(*best);
    Ok(decoded)
}

fn speed(decoded: Decoded, time: Duration) -> f64 {
    decoded.length() / time.as_secs_f64()
}

fn main() -> Result<()> {
    println!("| file | aldio | Symphonia | aldio is faster by |");
    println!("|---|---|---|---|");
    for path in std::env::args_os().skip(1) {
        let data = std::fs::read(&path)?;
        let name = Path::new(&path).file_name().unwrap_or_default().to_string_lossy();
        let (mut our_time, mut their_time) = (Duration::MAX, Duration::MAX);
        let mut run = || {
            let ours = time(with_aldio, &data, &mut our_time).map_err(|error| format!("aldio, {name}: {error}"))?;
            Ok::<_, Box<dyn Error>>((ours, time(with_symphonia, &data, &mut their_time)))
        };
        // In turns, so that both see the same load of the machine.
        for _ in 1..RUNS {
            run()?.1.ok();
        }
        let (ours, theirs) = run()?;
        let our_speed = speed(ours, our_time);
        match theirs {
            Ok(theirs) => {
                let difference = ours.length() - theirs.length();
                if difference.abs() > 0.1 {
                    eprintln!("{name}: the lengths differ by {difference:.3} seconds");
                }
                let their_speed = speed(theirs, their_time);
                println!(
                    "| {name} | {our_speed:.0} | {their_speed:.0} | {:.2} |",
                    our_speed / their_speed
                );
            }
            Err(error) => {
                eprintln!("Symphonia, {name}: {error}");
                println!("| {name} | {our_speed:.0} | unsupported | |");
            }
        }
    }
    Ok(())
}
