//! Threads that decode pictures side by side.

use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, PoisonError,
        mpsc::{Receiver, Sender, channel},
    },
    thread::{Builder, JoinHandle},
};

pub type Job = Box<dyn FnOnce() + Send>;

/// Starts jobs in the order they come in. A job may wait for earlier ones, they are already done or on another thread.
pub struct Pool {
    jobs: Option<Sender<Job>>,
    workers: Vec<JoinHandle<()>>,
}

impl Pool {
    /// With one thread or when the system grants none the caller does the work.
    pub fn new(threads: usize) -> Self {
        let (jobs, receiver) = channel::<Job>();
        let receiver = Arc::new(Mutex::new(receiver));
        let count = if threads > 1 { threads } else { 0 };
        let start = |_| {
            let receiver = Arc::clone(&receiver);
            Builder::new()
                .name("hevc".to_owned())
                .spawn(move || work(&receiver))
                .ok()
        };
        let workers: Vec<_> = (0..count).map_while(start).collect();
        Self {
            jobs: (!workers.is_empty()).then_some(jobs),
            workers,
        }
    }

    /// Jobs that can run at once besides the caller.
    pub const fn threads(&self) -> usize {
        self.workers.len()
    }

    pub fn run(&self, job: Job) {
        match &self.jobs {
            Some(jobs) => {
                // the workers live as long as the sender
                if let Err(refused) = jobs.send(job) {
                    refused.0();
                }
            }
            None => job(),
        }
    }
}

fn work(receiver: &Mutex<Receiver<Job>>) {
    loop {
        let job = receiver.lock().unwrap_or_else(PoisonError::into_inner).recv();
        match job {
            // the picture tells about the panic; without threads the jobs that wait would never tell anything
            Ok(job) => drop(catch_unwind(AssertUnwindSafe(job))),
            Err(_) => return,
        }
    }
}

impl Drop for Pool {
    fn drop(&mut self) {
        self.jobs = None;
        for worker in self.workers.drain(..) {
            // panics end in the thread
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_run_after_panics_of_others() {
        let pool = Pool::new(2);
        for _ in 0..4 {
            pool.run(Box::new(|| panic!("a job that fails")));
        }
        let (sender, receiver) = channel();
        pool.run(Box::new(move || sender.send(()).expect("somebody listens")));
        receiver.recv().unwrap();
    }
}
