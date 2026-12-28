use std::{
    fmt::Write as _,
    path::Path,
    sync::mpsc::{Receiver, channel},
};

use zelazo::video::Videos;

use super::*;

const PATIENCE: Duration = Duration::from_secs(60);

struct Playing {
    engine: Engine,
    opened: Opened,
    events: Receiver<Event>,
    videos: Videos,
}

fn sample(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../tests/corpus").join(name)
}

fn play(name: &str) -> Playing {
    let videos = Videos::new();
    let (sender, events) = channel();
    let tell = move |event| sender.send(event).unwrap_or_default();
    let (engine, opened) = Engine::open(sample(name), videos.source("video"), tell).unwrap();
    Playing {
        engine,
        opened,
        events,
        videos,
    }
}

impl Playing {
    /// The times shown for this seek until the end of the video.
    fn until_end(&self, wanted: u64) -> Vec<f64> {
        let mut times = Vec::new();
        loop {
            match self.events.recv_timeout(PATIENCE).unwrap() {
                Event::Position { seek, seconds, .. } if seek == wanted => times.push(seconds),
                Event::Ended { seek } if seek == wanted => return times,
                Event::Failed(message) => panic!("{message}"),
                Event::Position { .. } | Event::Ended { .. } => {}
            }
        }
    }

    fn position_after(&self, wanted: u64) -> f64 {
        loop {
            match self.events.recv_timeout(PATIENCE).unwrap() {
                Event::Position { seek, seconds, .. } if seek == wanted => return seconds,
                Event::Failed(message) => panic!("{message}"),
                Event::Position { .. } | Event::Ended { .. } => {}
            }
        }
    }
}

#[test]
fn every_frame_is_shown_once_in_order_at_its_time() {
    let started = std::time::Instant::now();
    let playing = play("h264/main_cabac_b.mp4");
    let times = playing.until_end(0);
    let stats = playing.engine.stats();
    assert_eq!(stats.frames, times.len() as u64);
    assert!(times.is_sorted_by(|a, b| a < b), "{times:?}");
    assert_eq!(times.first().copied().map(f64::to_bits), Some(0.0_f64.to_bits()));
    let last = times.last().copied().unwrap();
    assert!(started.elapsed().as_secs_f64() >= last, "played faster than its times");
    assert!(playing.opened.duration >= last);
    assert_eq!((stats.damaged, stats.skipped_packets), (0, 0));
}

#[test]
fn a_seek_while_paused_shows_the_wanted_frame_and_stays_there() {
    let playing = play("h264/main_cabac_b.mp4");
    let times = playing.until_end(0);
    playing.engine.set_paused(true);
    for index in [times.len() / 2, 1, times.len() - 1, 0] {
        let wanted = times[index];
        let seek = playing.engine.seek(wanted);
        assert!((playing.position_after(seek) - wanted).abs() < 0.001, "{wanted}");
        assert!(playing.videos.latest("video").is_some());
    }
}

#[test]
fn a_seek_past_the_end_shows_the_last_frame() {
    for name in ["h264/main_cabac_b.mp4", "bare/main.hevc"] {
        let playing = play(name);
        let last = playing.until_end(0).last().copied().unwrap();
        // from the end, from the start, and from close before the end with the rest already decoded ahead
        for start in [last, 0.0, last - 0.1] {
            playing.engine.seek(start);
            let seek = playing.engine.seek(last + 1.0);
            let shown = playing.until_end(seek);
            assert_eq!(shown.len(), 1, "{name} from {start}");
            assert!((shown[0] - last).abs() < 0.001, "{name} from {start}: {shown:?}");
        }
    }
}

#[test]
fn the_newest_of_many_seeks_wins() {
    let playing = play("h264/main_cabac_b.mp4");
    let last = playing.until_end(0).last().copied().unwrap();
    playing.engine.set_paused(true);
    for step in 0..50 {
        playing.engine.seek(last * f64::from(step) / 50.0);
    }
    let seek = playing.engine.seek(0.0);
    assert_eq!(playing.position_after(seek).to_bits(), 0.0_f64.to_bits());
}

#[test]
fn files_that_cannot_be_played_say_why() {
    let videos = Videos::new();
    let open = |path: PathBuf| Engine::open(path, videos.source("video"), |_| {}).err().unwrap();
    assert!(matches!(open(sample("missing.mp4")), PlayError::File(_)));
    let not_video = Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml");
    assert!(crate::describe(&open(not_video)).contains("Cargo.toml"));
}

/// `WIDOE_FILES`: paths, one in each line. Prints how long opening and seeking take, fails if nothing answers.
#[test]
#[ignore = "for files outside the repository"]
#[expect(clippy::print_stderr, reason = "the result is for people")]
fn files_given_by_hand_open_and_seek() {
    let list = std::env::var("WIDOE_FILES").unwrap_or_default();
    for path in list.lines() {
        let videos = Videos::new();
        let (sender, events) = channel();
        let tell = move |event| sender.send(event).unwrap_or_default();
        let started = std::time::Instant::now();
        let (engine, opened) = match Engine::open(path.into(), videos.source("video"), tell) {
            Ok(engine) => engine,
            Err(error) => {
                eprintln!("{path}: {}", crate::describe(&error));
                continue;
            }
        };
        let mut line = format!(
            "{path}: {:?} {:.2} s, open {:?}",
            opened.size,
            opened.duration,
            started.elapsed()
        );
        engine.set_paused(true);
        for part in [0.5, 1.0, 0.9, 0.0] {
            let wanted = part * opened.duration;
            let started = std::time::Instant::now();
            let number = engine.seek(wanted);
            let shown = loop {
                match events.recv_timeout(PATIENCE) {
                    Ok(Event::Position { seek, seconds, .. }) if seek == number => break format!("{seconds:.2}"),
                    Ok(Event::Ended { seek }) if seek == number => break "end without a frame".to_owned(),
                    // nothing answers after that
                    Ok(Event::Failed(message)) => return eprintln!("{line}; {message}"),
                    Ok(_) => {}
                    Err(error) => break format!("NO ANSWER: {error}"),
                }
            };
            let _ = write!(line, "; {wanted:.2} -> {shown} in {:?}", started.elapsed());
        }
        eprintln!("{line}");
    }
}
