//! `widoe-player FILE`: plays the video of a file with the decoders of widoe, without sound.

mod app;
mod clock;
mod engine;
mod picture;

use std::{error::Error, path::PathBuf, process::ExitCode};

use zelazo::{
    app::Inbox,
    protocol::Server,
    shell::{WindowOptions, run_app},
    video::Videos,
};

use crate::{
    app::{BAR_HEIGHT, Msg, Player, VIDEO_SOURCE},
    engine::{Engine, Opened, Stats},
};

const USAGE: &str = "usage: widoe-player FILE

  wheel, Left, Right           10 seconds back or on, with Ctrl 1 second
  double click, F              full screen
  Space                        pause
  Escape                       leave full screen
  Q                            quit";
const LARGEST_PICTURE: (f32, f32) = (1280.0, 720.0);
const SMALLEST_PICTURE: (f32, f32) = (480.0, 270.0);
const SMALLEST_WINDOW: (u32, u32) = (240, 160);

/// An error with all its causes in one line.
pub fn describe(error: &dyn Error) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    while let Some(cause) = source {
        message = format!("{message}: {cause}");
        source = cause.source();
    }
    message
}

/// The window opens with the shape of the video, not larger than a common screen and not too small for the bar.
fn window_size((width, height): (u32, u32)) -> (u32, u32) {
    let (width, height) = (width as f32, height as f32);
    let within = |(across, down): (f32, f32)| (across / width).min(down / height);
    let scale = 1.0_f32.max(within(SMALLEST_PICTURE)).min(within(LARGEST_PICTURE));
    let sides = (width * scale, height * scale + BAR_HEIGHT);
    let at_least = |side: f32, smallest: u32| (side.round() as u32).max(smallest);
    (
        at_least(sides.0, SMALLEST_WINDOW.0),
        at_least(sides.1, SMALLEST_WINDOW.1),
    )
}

fn report(opened: &Opened, stats: &Stats) -> String {
    let frames = stats.frames.max(1) as f64;
    let average = stats.decoding.as_secs_f64() / frames;
    format!(
        "{} {}x{}: {} frames decoded at {:.0} per second ({:.1} ms each, the slowest {:.1} ms), {} late, {} damaged, {} packets skipped",
        opened.codec,
        opened.size.0,
        opened.size.1,
        stats.frames,
        average.recip(),
        average * 1000.0,
        stats.slowest.as_secs_f64() * 1000.0,
        stats.late,
        stats.damaged,
        stats.skipped_packets,
    )
}

fn play(path: PathBuf) -> Result<String, Box<dyn Error>> {
    let name = path
        .file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned();
    let videos = Videos::new();
    let inbox = Inbox::new();
    let events = inbox.clone();
    let (engine, opened) = Engine::open(path, videos.source(VIDEO_SOURCE), move |event| {
        events.send(Msg::Engine(event));
    })?;
    let (width, height) = window_size(opened.size);
    let options = WindowOptions {
        title: format!("{name} - {}", opened.codec),
        app_id: Some("widoe-player".to_owned()),
        min_size: Some(SMALLEST_WINDOW),
        ..WindowOptions::default()
    };
    let player = Player::new(Some(engine), opened.duration, opened.size);
    let server = run_app(player, options, |harness| {
        Server::new(harness.size(width, height).videos(videos).listen(&inbox))
    })?;
    let stats = server.harness().app().engine().map(Engine::stats).unwrap_or_default();
    Ok(report(&opened, &stats))
}

#[expect(clippy::print_stderr, reason = "a command line tool reports here")]
fn main() -> ExitCode {
    let mut arguments = std::env::args_os().skip(1);
    let (Some(path), None) = (arguments.next(), arguments.next()) else {
        eprintln!("{USAGE}");
        return ExitCode::FAILURE;
    };
    match play(path.into()) {
        Ok(report) => {
            eprintln!("{report}");
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("error: {}", describe(&*error));
            ExitCode::FAILURE
        }
    }
}
