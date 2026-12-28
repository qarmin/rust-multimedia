use std::time::{Duration, Instant};

use super::{Event, Shared};

/// A frame this much after its time counts as late, and playing goes on from it at the normal rate.
const LATE: Duration = Duration::from_millis(40);
/// A longer gap between two frames comes from damaged times and is not waited for.
const LONGEST_GAP_SECONDS: f64 = 10.0;

/// The moment a frame was shown and its time in the video.
#[derive(Clone, Copy)]
struct Anchor {
    at: Instant,
    seconds: f64,
}

impl Anchor {
    /// `None` when the frame does not follow the anchor.
    fn due(self, seconds: f64) -> Option<Instant> {
        let ahead = seconds - self.seconds;
        (0.0..LONGEST_GAP_SECONDS)
            .contains(&ahead)
            .then(|| self.at + Duration::from_secs_f64(ahead))
    }
}

pub fn run(shared: &Shared) {
    let mut anchor: Option<Anchor> = None;
    let mut last_shown = 0.0;
    let mut told_end = None;
    let mut state = shared.lock();
    while !state.closing {
        let now = Instant::now();
        let Some(next) = state.queue.front() else {
            if state.at_end && told_end != Some(state.seek) {
                told_end = Some(state.seek);
                (shared.tell)(Event::Ended { seek: state.seek });
            }
            state = shared.wait(state);
            continue;
        };
        if !next.at_once {
            if state.paused {
                anchor = None;
                state = shared.wait(state);
                continue;
            }
            let from = *anchor.get_or_insert(Anchor {
                at: now,
                seconds: last_shown,
            });
            match from.due(next.seconds) {
                Some(due) if due > now => {
                    state = shared.wait_for(state, due - now);
                    continue;
                }
                Some(due) if now - due <= LATE => {}
                Some(_) => {
                    anchor = None;
                    state.stats.late += 1;
                }
                None => anchor = None,
            }
        }
        let Some(ready) = state.queue.pop_front() else {
            continue;
        };
        last_shown = ready.seconds;
        if ready.at_once || anchor.is_none() {
            anchor = Some(Anchor {
                at: now,
                seconds: last_shown,
            });
        }
        // under the lock, so that no frame from before a seek comes after its answer
        shared.source.push(ready.frame);
        (shared.tell)(Event::Position {
            seek: state.seek,
            seconds: last_shown,
            size: ready.size,
        });
        shared.changed.notify_all();
    }
}
