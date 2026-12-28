//! Decodes pictures side by side. They begin in the order of decoding and wait for rows of their references, so that the
//! oldest one never waits for long.

use std::{
    any::Any,
    collections::{BTreeMap, VecDeque},
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread::{self, JoinHandle},
};

use crate::decoders::{
    common::{interrupt, limits::Cancel},
    h264::decoding::{CodedPicture, LocatedFault, Workspace},
};

/// Pictures that wait in front of the threads, so that these never run dry.
const WAITING: usize = 2;

type Outcome = Result<Result<(), LocatedFault>, Box<dyn Any + Send>>;

struct Task {
    number: u64,
    picture: CodedPicture,
    cancel: Cancel,
}

#[derive(Default)]
struct Queue {
    tasks: VecDeque<Task>,
    /// Of pictures by number, until all before them are done as well.
    outcomes: BTreeMap<u64, Outcome>,
    running: usize,
    ends: bool,
}

#[derive(Default)]
struct Shared {
    queue: Mutex<Queue>,
    /// There is something to do, or it ends.
    has_task: Condvar,
    has_outcome: Condvar,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn work(&self) {
        let mut workspace = Workspace::default();
        let mut queue = self.lock();
        loop {
            if let Some(task) = queue.tasks.pop_front() {
                queue.running += 1;
                drop(queue);
                let outcome = interrupt::watching(&task.cancel, || decode(&task.picture, &mut workspace));
                drop(task.picture);
                queue = self.lock();
                queue.running -= 1;
                queue.outcomes.insert(task.number, outcome);
                self.has_outcome.notify_all();
            } else if queue.ends {
                return;
            } else {
                queue = self.has_task.wait(queue).unwrap_or_else(PoisonError::into_inner);
            }
        }
    }
}

fn decode(picture: &CodedPicture, workspace: &mut Workspace) -> Outcome {
    let outcome = catch_unwind(AssertUnwindSafe(|| picture.decode(workspace)));
    picture.buffer.end_picture();
    outcome
}

#[derive(Default)]
pub(crate) struct Workers {
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    count: usize,
    workspace: Workspace,
    next: u64,
    /// The first picture whose outcome was not looked at.
    checked: u64,
}

impl Workers {
    /// Up to one decodes on the thread that asks.
    pub(crate) fn set_count(&mut self, count: usize) {
        if count != self.count {
            self.stop();
            self.count = count;
        }
    }

    /// Decodes a picture now or later, but does not let too many pile up.
    pub(crate) fn decode(&mut self, picture: CodedPicture) {
        picture.buffer.begin_picture();
        let number = self.next;
        self.next += 1;
        if self.count <= 1 {
            let outcome = decode(&picture, &mut self.workspace);
            self.shared.lock().outcomes.insert(number, outcome);
            return;
        }
        while self.threads.len() < self.count {
            let shared = Arc::clone(&self.shared);
            self.threads.push(thread::spawn(move || shared.work()));
        }
        let mut queue = self.shared.lock();
        while queue.tasks.len() >= WAITING {
            queue = self
                .shared
                .has_outcome
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
        queue.tasks.push_back(Task {
            number,
            picture,
            cancel: interrupt::current(),
        });
        drop(queue);
        self.shared.has_task.notify_one();
    }

    /// The faults of the pictures that are done, in the order of decoding, one of each.
    pub(crate) fn take_faults(&mut self) -> Vec<LocatedFault> {
        let mut queue = self.shared.lock();
        let mut faults = Vec::new();
        while let Some(outcome) = queue.outcomes.remove(&self.checked) {
            self.checked += 1;
            match outcome {
                Ok(result) => faults.extend(result.err()),
                Err(panic) => {
                    drop(queue);
                    resume_unwind(panic);
                }
            }
        }
        faults
    }

    pub(crate) fn wait(&self) {
        let mut queue = self.shared.lock();
        while !queue.tasks.is_empty() || queue.running > 0 {
            queue = self
                .shared
                .has_outcome
                .wait(queue)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    fn stop(&mut self) {
        self.shared.lock().ends = true;
        self.shared.has_task.notify_all();
        for thread in self.threads.drain(..) {
            // it never panics outside of the decoding, which is caught
            let _ = thread.join();
        }
        self.shared.lock().ends = false;
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        // what nobody has begun is of no use any more
        self.shared.lock().tasks.clear();
        self.stop();
    }
}
