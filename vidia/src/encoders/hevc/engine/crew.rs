//! Codes pictures that depend on each other on several threads: any whose references are there, and the rows of trees inside of them. What comes
//! out is the same for every number of threads.

use std::{
    sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError},
    thread,
};

use crate::encoders::hevc::engine::{
    Config, Packet,
    headers::SliceKind,
    picture::{Anchor, Order, Picture},
    pixel::Pixel,
};

/// Where a reference comes from.
#[derive(Clone)]
pub enum Link<S> {
    Coded(Arc<Anchor<S>>),
    /// Another task of the same run.
    Task(usize),
}

pub struct Task<S> {
    pub order: Order<S>,
    pub refs: [Option<Link<S>>; 2],
}

impl<S> Task<S> {
    /// Pictures that many others wait for come first.
    const fn rank(&self) -> usize {
        match self.order.kind {
            SliceKind::Idr | SliceKind::P => 0,
            SliceKind::B if self.order.is_reference => 1,
            SliceKind::B => 2,
        }
    }
}

struct Active<'a, S> {
    task: usize,
    picture: Picture<'a, S>,
}

struct Board<'a, S> {
    is_started: Vec<bool>,
    /// The picture for others, before it is written.
    anchors: Vec<Option<Arc<Anchor<S>>>>,
    packets: Vec<Option<Packet>>,
    /// Pictures whose trees are being decided, each with the number of threads at work.
    active: Vec<(Arc<Active<'a, S>>, usize)>,
    has_failed: bool,
}

/// Lets the other threads stop when one panics, as they would wait for its picture for ever.
struct Alarm<'c, 'a, S>(&'c Crew<'a, S>);

impl<S> Drop for Alarm<'_, '_, S> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.update(|board| board.has_failed = true);
        }
    }
}

struct Crew<'a, S> {
    cfg: &'a Config,
    tasks: &'a [Task<S>],
    board: Mutex<Board<'a, S>>,
    changed: Condvar,
}

impl<'a, S> Crew<'a, S> {
    fn board(&self) -> MutexGuard<'_, Board<'a, S>> {
        self.board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn update(&self, change: impl FnOnce(&mut Board<'a, S>)) {
        change(&mut self.board());
        self.changed.notify_all();
    }
}

impl<'a, S: Pixel> Crew<'a, S> {
    fn work(&self) {
        let _alarm = Alarm(self);
        let mut board = self.board();
        while !board.has_failed && board.packets.iter().any(Option::is_none) {
            if let Some((task, refs)) = self.next_task(&board) {
                board.is_started[task] = true;
                let active = Arc::new(Active {
                    task,
                    picture: Picture::new(self.cfg, &self.tasks[task].order, refs),
                });
                board.active.push((Arc::clone(&active), 1));
                drop(board);
                self.changed.notify_all();
                self.code(&active);
            } else if let Some(active) = self.join(&mut board) {
                drop(board);
                active.picture.wave.work(&mut active.picture.frame());
            } else {
                drop(self.changed.wait(board).unwrap_or_else(PoisonError::into_inner));
            }
            board = self.board();
        }
    }

    /// The most urgent picture whose references are there.
    fn next_task(&self, board: &Board<'a, S>) -> Option<(usize, [Option<Arc<Anchor<S>>>; 2])> {
        let find = |link: &Option<Link<S>>| match link {
            None => Some(None),
            Some(Link::Coded(anchor)) => Some(Some(Arc::clone(anchor))),
            Some(Link::Task(task)) => board.anchors[*task].clone().map(Some),
        };
        let waiting = (0..self.tasks.len()).filter(|&task| !board.is_started[task]);
        let ready = waiting.filter_map(|task| {
            let [first, second] = &self.tasks[task].refs;
            Some((task, [find(first)?, find(second)?]))
        });
        ready.min_by_key(|&(task, _)| (self.tasks[task].rank(), task))
    }

    /// A picture that has rows for one more thread.
    fn join(&self, board: &mut Board<'a, S>) -> Option<Arc<Active<'a, S>>> {
        let open = board.active.iter_mut().filter(|(active, threads)| {
            let wave = &active.picture.wave;
            wave.has_rows() && *threads < wave.most_threads()
        });
        let (active, threads) = open.min_by_key(|(active, _)| (self.tasks[active.task].rank(), active.task))?;
        *threads += 1;
        Some(Arc::clone(active))
    }

    fn code(&self, active: &Arc<Active<'a, S>>) {
        let picture = &active.picture;
        let mut frame = picture.frame();
        picture.wave.work(&mut frame);
        let mut had_help = false;
        self.update(|board| {
            // all rows are taken, so nobody can join any more
            had_help = board
                .active
                .extract_if(.., |(other, _)| Arc::ptr_eq(other, active))
                .any(|(_, threads)| threads > 1);
        });
        if had_help {
            picture.wave.collect(&mut frame);
        }
        let decided = picture.filter(frame);
        if self.tasks[active.task].order.is_reference {
            let anchor = Arc::new(picture.anchor(&decided));
            self.update(|board| board.anchors[active.task] = Some(anchor));
        }
        let packet = picture.write(&decided);
        self.update(|board| board.packets[active.task] = Some(packet));
    }
}

/// Codes all pictures. The results are in the order of the tasks; only references have an anchor.
pub fn run<S: Pixel>(cfg: &Config, tasks: &[Task<S>]) -> Vec<(Packet, Option<Arc<Anchor<S>>>)> {
    let crew = Crew {
        cfg,
        tasks,
        board: Mutex::new(Board {
            is_started: vec![false; tasks.len()],
            anchors: tasks.iter().map(|_| None).collect(),
            packets: tasks.iter().map(|_| None).collect(),
            active: Vec::new(),
            has_failed: false,
        }),
        changed: Condvar::new(),
    };
    thread::scope(|scope| {
        for _ in 1..cfg.threads {
            scope.spawn(|| crew.work());
        }
        crew.work();
    });
    let board = crew.board.into_inner().unwrap_or_else(PoisonError::into_inner);
    let packets = board
        .packets
        .into_iter()
        .map(|packet| packet.expect("all pictures are coded"));
    packets.zip(board.anchors).collect()
}
