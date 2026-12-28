//! Progress on the terminal and Ctrl+C.

use std::{
    io::{self, IsTerminal, StderrLock, Write},
    process,
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc::{RecvTimeoutError, Sender, channel},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use vidia::{Cancel, Control, Progress, Unit};

const REDRAW: Duration = Duration::from_millis(150);
/// Nothing is shown for work that is over at once.
const PATIENCE: Duration = Duration::from_millis(400);
/// Below it the time that is left is a wild guess.
const LEAST_KNOWN: f64 = 0.03;
/// What a shell reports for a program stopped by Ctrl+C.
pub(crate) const EXIT_STOPPED: u8 = 130;

/// The operation of this run of the program, which Ctrl+C stops and whose progress is shown on standard error.
pub(crate) struct Watch {
    pub(crate) control: Control,
    screen: Arc<Mutex<Screen>>,
    drawing: Option<(Sender<()>, JoinHandle<()>)>,
}

#[derive(Default)]
struct Screen {
    is_drawn: bool,
    label: String,
}

fn lock(screen: &Mutex<Screen>) -> MutexGuard<'_, Screen> {
    screen.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Screen {
    fn clear(&mut self, err: &mut StderrLock<'_>) {
        if self.is_drawn {
            let _terminal_may_be_gone = write!(err, "\r\x1b[K").and_then(|()| err.flush());
            self.is_drawn = false;
        }
    }

    fn draw(&mut self, progress: &Progress, running: Duration) {
        let mut err = io::stderr().lock();
        self.clear(&mut err);
        let line = line(&self.label, progress, running);
        let _terminal_may_be_gone = write!(err, "{line}").and_then(|()| err.flush());
        self.is_drawn = true;
    }
}

fn line(label: &str, progress: &Progress, running: Duration) -> String {
    const MEGA: u64 = 1_000_000;
    let Progress {
        fraction,
        stage,
        done,
        total,
        unit,
    } = *progress;
    let percent = fraction * 100.0;
    let count = match (unit, total) {
        (_, 0) => String::new(),
        (Unit::Bytes, _) => format!(" {}/{} MB", done / MEGA, total.div_ceil(MEGA)),
        _ => format!(" {done}/{total} {unit}"),
    };
    let left = if fraction > LEAST_KNOWN {
        let seconds = running.as_secs_f64() * (1.0 - fraction) / fraction;
        format!(", {:.0} s left", seconds.ceil())
    } else {
        String::new()
    };
    let label = if label.is_empty() {
        String::new()
    } else {
        format!("{label}: ")
    };
    format!("{percent:3.0}% {label}{stage}{count}{left}")
}

/// The first Ctrl+C asks the operation to stop, the second one ends the program at once.
fn stop_on_interrupt(cancel: &Cancel) {
    static INTERRUPTS: AtomicU64 = AtomicU64::new(0);
    let cancel = cancel.clone();
    let _without_it_the_program_just_ends = ctrlc::set_handler(move || {
        cancel.cancel();
        if INTERRUPTS.fetch_add(1, Ordering::Relaxed) > 0 {
            process::exit(EXIT_STOPPED.into());
        }
    });
}

impl Watch {
    pub(crate) fn start() -> Self {
        let control = Control::default();
        stop_on_interrupt(control.flag());
        let screen = Arc::new(Mutex::new(Screen::default()));
        let drawing = io::stderr().is_terminal().then(|| {
            let (stop, stopped) = channel();
            let (control, screen) = (control.clone(), Arc::clone(&screen));
            let thread = thread::spawn(move || {
                let start = Instant::now();
                while stopped
                    .recv_timeout(REDRAW)
                    .is_err_and(|error| error == RecvTimeoutError::Timeout)
                {
                    if start.elapsed() > PATIENCE {
                        lock(&screen).draw(&control.progress(), start.elapsed());
                    }
                }
            });
            (stop, thread)
        });
        Self {
            control,
            screen,
            drawing,
        }
    }

    /// Share and name of one of several files that are worked on one after another.
    pub(crate) fn file(&self, index: usize, count: usize) -> Control {
        if count > 1 {
            lock(&self.screen).label = format!("file {} of {count}", index + 1);
        }
        self.control.part(1.0 / count as f64)
    }

    /// Nothing is drawn as long as the result lives, so that other text can be written.
    pub(crate) fn pause(&self) -> impl Drop + use<'_> {
        let mut screen = lock(&self.screen);
        screen.clear(&mut io::stderr().lock());
        screen
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        if let Some((stop, thread)) = self.drawing.take() {
            drop(stop);
            let _nothing_to_do = thread.join();
        }
        lock(&self.screen).clear(&mut io::stderr().lock());
    }
}

#[cfg(test)]
mod tests {
    use vidia::Stage;

    use super::*;

    #[test]
    fn a_line_tells_what_is_known() {
        let control = Control::default();
        let meter = control.stage(Stage::Decoding, Unit::Pictures, 200, 1.0);
        let running = Duration::from_secs(10);
        assert_eq!(line("", &control.progress(), running), "  0% decoding 0/200 pictures");
        meter.add(50);
        let text = line("file 2 of 3", &control.progress(), running);
        assert_eq!(text, " 25% file 2 of 3: decoding 50/200 pictures, 30 s left");
    }
}
