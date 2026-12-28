//! Threads that wait for the system in place of an operation, which then can be stopped. They are kept for a while, because starting one costs more than reading a short file.

use std::{
    io,
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc::{Sender, channel},
    },
    thread,
    time::Duration,
};

type Work = Box<dyn FnOnce() + Send>;

/// How long a thread without work stays.
const IDLE_TIME: Duration = Duration::from_secs(5);

struct Idle {
    number: u64,
    work: Sender<Work>,
}

static IDLE: Mutex<Vec<Idle>> = Mutex::new(Vec::new());
static NUMBER: AtomicU64 = AtomicU64::new(0);

fn idle() -> MutexGuard<'static, Vec<Idle>> {
    IDLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Fails when the system gives no thread; the work is lost then.
pub(crate) fn run(work: impl FnOnce() + Send + 'static) -> io::Result<()> {
    let mut work: Work = Box::new(work);
    // Taken out in a statement of its own, so that the list is not locked meanwhile.
    let free = idle().pop();
    if let Some(free) = free {
        match free.work.send(work) {
            Ok(()) => return Ok(()),
            Err(lost) => work = lost.0,
        }
    }
    let builder = thread::Builder::new().name("audia".to_owned());
    builder.spawn(move || serve(work)).map(drop)
}

fn serve(mut work: Work) {
    let number = NUMBER.fetch_add(1, Ordering::Relaxed);
    let (sender, receiver) = channel();
    loop {
        work();
        idle().push(Idle {
            number,
            work: sender.clone(),
        });
        let next = receiver.recv_timeout(IDLE_TIME).ok().or_else(|| {
            let mut idle = idle();
            let place = idle.iter().position(|other| other.number == number);
            let is_free = place.map(|place| idle.remove(place)).is_some();
            drop(idle);
            // Whoever took it out of the list is about to send something.
            (!is_free).then(|| receiver.recv_timeout(IDLE_TIME).ok()).flatten()
        });
        match next {
            Some(next) => work = next,
            None => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_work_is_done() {
        let (sender, receiver) = channel();
        for number in 0..200 {
            let sender = sender.clone();
            run(move || sender.send(number).unwrap()).unwrap();
        }
        drop(sender);
        let mut done: Vec<i32> = receiver.iter().collect();
        done.sort_unstable();
        assert_eq!(done, Vec::from_iter(0..200));
    }
}
