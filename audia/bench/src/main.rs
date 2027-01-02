//! Decodes files with audia, Symphonia and (feature `ffmpeg`) ffmpeg from memory and prints a table of how long it took.

use std::{
    error::Error,
    io::Cursor,
    path::Path,
    time::{Duration, Instant},
};

use audia::{AudioReader, ReaderOptions};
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

fn with_audia(data: &[u8]) -> Result<Decoded> {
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

#[cfg(feature = "ffmpeg")]
fn with_ffmpeg(data: &[u8]) -> Result<Decoded> {
    unsafe extern "C" {
        fn decode_with_ffmpeg(data: *const u8, size: i64, rate: *mut i32, channels: *mut i32) -> i64;
    }
    let (mut rate, mut channels) = (0, 0);
    // SAFETY: the function reads `size` bytes behind `data` and writes the two numbers.
    let samples = unsafe { decode_with_ffmpeg(data.as_ptr(), data.len().try_into()?, &mut rate, &mut channels) };
    let channels = usize::try_from(channels)?;
    Ok(Decoded {
        samples: usize::try_from(samples)? * channels,
        rate: rate.try_into()?,
        channels,
    })
}

#[cfg(not(feature = "ffmpeg"))]
fn with_ffmpeg(_: &[u8]) -> Result<Decoded> {
    Err("built without the feature `ffmpeg`".into())
}

struct Competitor {
    name: &'static str,
    decode: fn(&[u8]) -> Result<Decoded>,
}

const COMPETITORS: [Competitor; 2] = [
    Competitor {
        name: "Symphonia",
        decode: with_symphonia,
    },
    Competitor {
        name: "ffmpeg",
        decode: with_ffmpeg,
    },
];

fn time(decode: fn(&[u8]) -> Result<Decoded>, data: &[u8], best: &mut Duration) -> Result<Decoded> {
    let start = Instant::now();
    let decoded = decode(data)?;
    *best = start.elapsed().min(*best);
    Ok(decoded)
}

fn speed(decoded: Decoded, time: Duration) -> f64 {
    decoded.length() / time.as_secs_f64()
}

/// Speeds of the competitor and how many times audia is as fast.
fn compared(name: &str, ours: Decoded, our_speed: f64, theirs: Result<Decoded>, best: Duration) -> [String; 2] {
    match theirs {
        Ok(theirs) => {
            let difference = ours.length() - theirs.length();
            if difference.abs() > 0.1 {
                eprintln!("{name}: the lengths differ by {difference:.3} seconds");
            }
            let their_speed = speed(theirs, best);
            [format!("{their_speed:.0}"), format!("{:.2}", our_speed / their_speed)]
        }
        Err(error) => {
            eprintln!("{name}: {error}");
            ["unsupported".into(), String::new()]
        }
    }
}

fn main() -> Result<()> {
    let names = COMPETITORS.map(|competitor| format!("{0} | audia / {0}", competitor.name));
    println!("| file | audia | {} |", names.join(" | "));
    println!("|---|---|{}", "---|---|".repeat(COMPETITORS.len()));
    for path in std::env::args_os().skip(1) {
        let data = std::fs::read(&path)?;
        let file = Path::new(&path).file_name().unwrap_or_default().to_string_lossy();
        let mut our_time = Duration::MAX;
        let mut their_times = [Duration::MAX; COMPETITORS.len()];
        // In turns, so that all see the same load of the machine.
        let mut run = || {
            let ours = time(with_audia, &data, &mut our_time).map_err(|error| format!("audia, {file}: {error}"))?;
            let mut place = 0;
            let theirs = COMPETITORS.map(|competitor| {
                place += 1;
                time(competitor.decode, &data, &mut their_times[place - 1])
            });
            Ok::<_, Box<dyn Error>>((ours, theirs))
        };
        for _ in 1..RUNS {
            let _ = run()?;
        }
        let (ours, theirs) = run()?;
        let our_speed = speed(ours, our_time);
        let columns = COMPETITORS
            .iter()
            .zip(theirs)
            .zip(their_times)
            .flat_map(|((competitor, theirs), best)| {
                let name = format!("{}, {file}", competitor.name);
                compared(&name, ours, our_speed, theirs, best)
            });
        println!(
            "| {file} | {our_speed:.0} | {} |",
            columns.collect::<Vec<_>>().join(" | ")
        );
    }
    Ok(())
}
