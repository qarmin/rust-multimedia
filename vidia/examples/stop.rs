//! Stops operations at random moments, prints how long they take to return:
//! `cargo run --release --example stop -- [--rounds N] [--only check,read] video.mp4 ...`.
#![expect(clippy::print_stdout, reason = "an example prints its result")]

use std::{
    env,
    error::Error,
    io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

use vidia::{
    ContainerFormat, Control, Limits, MappedFile, Threads, VideoReader,
    check::{CheckOptions, check},
    media::VideoCodec,
    repair::{RepairOptions, repair},
    transcode::{TranscodeOptions, transcode},
};

const ROUNDS: u32 = 10;
/// Of a linear congruential generator, enough to spread the moments.
const FACTOR: u32 = 1_664_525;
const STEP: u32 = 1_013_904_223;

type Operation = fn(&[u8], usize, &Control);

fn read_pictures(data: &[u8], _threads: usize, control: &Control) {
    let Ok(mut reader) = VideoReader::open(data, Limits::default(), control.flag()) else {
        return;
    };
    while let Ok(Some(_)) = reader.next_frame() {}
}

fn encode(codec: VideoCodec, data: &[u8], threads: usize, control: &Control) {
    let mut options = TranscodeOptions::new(codec);
    options.threads = Threads::new(threads);
    options.container = Some(ContainerFormat::Matroska);
    options.control = control.clone();
    if let Ok(job) = transcode(data, &options) {
        let _ = job.write_to(&mut io::sink(), control);
    }
}

const OPERATIONS: [(&str, Operation); 9] = [
    ("check", |data, threads, control| {
        let options = CheckOptions {
            threads: Threads::new(threads),
            control: control.clone(),
            ..CheckOptions::default()
        };
        let _ = check(data, &options);
    }),
    ("repair", |data, threads, control| {
        let options = RepairOptions {
            threads: Threads::new(threads),
            control: control.clone(),
            ..RepairOptions::default()
        };
        let _ = repair(data, &options);
    }),
    ("read", read_pictures),
    ("h264", |data, threads, control| {
        encode(VideoCodec::H264, data, threads, control);
    }),
    ("hevc", |data, threads, control| {
        encode(VideoCodec::Hevc, data, threads, control);
    }),
    ("av1", |data, threads, control| {
        encode(VideoCodec::Av1, data, threads, control);
    }),
    ("vp9", |data, threads, control| {
        encode(VideoCodec::Vp9, data, threads, control);
    }),
    ("vp8", |data, threads, control| {
        encode(VideoCodec::Vp8, data, threads, control);
    }),
    ("mpeg4", |data, threads, control| {
        encode(VideoCodec::Mpeg4Part2, data, threads, control);
    }),
];

/// Time from the wish to stop to the return, `None` when the operation was done before.
fn stop_after(operation: Operation, data: &[u8], threads: usize, wait: Duration) -> Option<Duration> {
    let control = Control::default();
    thread::scope(|scope| {
        let work = scope.spawn(|| {
            operation(data, threads, &control);
            Instant::now()
        });
        thread::sleep(wait);
        let is_done = work.is_finished();
        let asked = Instant::now();
        control.cancel();
        let returned = work.join().ok()?;
        (!is_done).then(|| returned.saturating_duration_since(asked))
    })
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut arguments = env::args().skip(1).peekable();
    let rounds = match arguments.next_if_eq("--rounds") {
        Some(_) => arguments.next().ok_or("--rounds needs a number")?.parse()?,
        None => ROUNDS,
    };
    let wanted = match arguments.next_if_eq("--only") {
        Some(_) => Some(arguments.next().ok_or("--only needs names of operations")?),
        None => None,
    };
    let is_wanted = |name: &str| {
        wanted
            .as_ref()
            .is_none_or(|wanted| wanted.split(',').any(|wanted| wanted == name))
    };
    let mut random = STEP;
    for path in arguments {
        let file = MappedFile::open(Path::new(&path))?;
        for (name, operation) in OPERATIONS.into_iter().filter(|&(name, _)| is_wanted(name)) {
            for threads in [1, 4] {
                let start = Instant::now();
                operation(&file, threads, &Control::default());
                let whole = start.elapsed();
                let mut worst = Duration::ZERO;
                for _ in 0..rounds {
                    random = random.wrapping_mul(FACTOR).wrapping_add(STEP);
                    let wait = whole.mul_f64(f64::from(random) / f64::from(u32::MAX));
                    worst = worst.max(stop_after(operation, &file, threads, wait).unwrap_or_default());
                }
                println!(
                    "{:6.1} ms after at most {:7.0} ms: {name}, {threads} threads, {path}",
                    worst.as_secs_f64() * 1e3,
                    whole.as_secs_f64() * 1e3
                );
            }
        }
    }
    Ok(())
}
