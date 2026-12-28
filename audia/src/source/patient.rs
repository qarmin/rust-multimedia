//! A file that a thread of its own reads. The system lets a program wait for a sleeping or busy disk inside a single read, and nothing can stop it there; whoever waits for a thread can stop waiting.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    sync::{
        Arc, Mutex, MutexGuard, PoisonError,
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::Duration,
};

use crate::{control::Cancel, threads};

/// Bytes that are read at once after a jump into a longer file.
const BLOCK_BYTES: usize = 1 << 16;
/// When the file is read from place to place, so that threads wait less often for each other.
const LONG_BLOCK_BYTES: usize = 1 << 18;
/// Demuxers go back and forth between the start, the end and the sound.
const MOST_KEPT: usize = 4;
const WAIT: Duration = Duration::from_millis(5);

struct Block {
    start: u64,
    data: Vec<u8>,
}

impl Block {
    /// The bytes from a place on, none when it lies outside.
    fn from(&self, position: u64) -> &[u8] {
        let start = position.checked_sub(self.start).map(usize::try_from);
        start
            .and_then(Result::ok)
            .and_then(|start| self.data.get(start..))
            .unwrap_or_default()
    }

    fn has(&self, position: u64) -> bool {
        !self.from(position).is_empty()
    }

    fn end(&self) -> u64 {
        self.start.saturating_add(self.data.len() as u64)
    }
}

/// The thread and what was agreed with it. It ends when nobody asks any more.
struct Worker {
    /// Empty blocks and how many bytes they are to get.
    questions: Sender<(Block, usize)>,
    answers: Receiver<(Block, io::Result<()>)>,
    /// Places that were asked for and have not come yet, in their order.
    coming: Vec<u64>,
    spare: Vec<Vec<u8>>,
    /// The last one that was used at the end.
    kept: Vec<Block>,
}

impl Worker {
    /// `read` appends up to a number of bytes from a place in the file.
    fn new(mut read: impl FnMut(u64, usize, &mut Vec<u8>) -> io::Result<()> + Send + 'static) -> io::Result<Self> {
        let (questions, work) = channel::<(Block, usize)>();
        let (done, answers) = channel();
        threads::run(move || {
            for (mut block, len) in work {
                let result = read(block.start, len, &mut block.data);
                if done.send((block, result)).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self {
            questions,
            answers,
            coming: Vec::new(),
            spare: Vec::new(),
            kept: Vec::with_capacity(MOST_KEPT),
        })
    }

    fn ask(&mut self, start: u64, len: usize) -> io::Result<()> {
        let mut data = self.spare.pop().unwrap_or_default();
        data.clear();
        self.coming.push(start);
        let sent = self.questions.send((Block { start, data }, len));
        sent.map_err(|_| io::Error::other("the thread that reads is gone"))
    }

    /// The bytes from `position` on, which lies within the file.
    fn read(&mut self, position: u64, size: u64, cancel: &Cancel) -> io::Result<&[u8]> {
        if let Some(index) = self.kept.iter().position(|block| block.has(position)) {
            let found = self.kept.remove(index);
            self.kept.push(found);
        } else {
            self.fetch(position, size, cancel)?;
        }
        Ok(self.kept.last().map(|block| block.from(position)).unwrap_or_default())
    }

    fn fetch(&mut self, position: u64, size: u64, cancel: &Cancel) -> io::Result<()> {
        let goes_on = self.kept.last().is_some_and(|last| last.end() == position);
        let start = if size <= LONG_BLOCK_BYTES as u64 { 0 } else { position };
        if !self.coming.contains(&start) {
            let len = if start == 0 { LONG_BLOCK_BYTES } else { BLOCK_BYTES };
            self.ask(start, len)?;
        }
        loop {
            match self.answers.recv_timeout(WAIT) {
                Ok((block, result)) => {
                    self.coming.remove(0);
                    if block.start != start {
                        self.spare.push(block.data);
                        continue;
                    }
                    result?;
                    if self.kept.len() == MOST_KEPT {
                        self.spare.push(self.kept.remove(0).data);
                    }
                    self.kept.push(block);
                    break;
                }
                Err(RecvTimeoutError::Disconnected) => return Err(io::Error::other("the thread that reads is gone")),
                // Not `Interrupted`, after which the caller would try again.
                Err(RecvTimeoutError::Timeout) if cancel.is_cancelled() => return Err(io::Error::other("cancelled")),
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        let end = position.max(self.kept.last().map_or(0, Block::end));
        if goes_on && end < size && self.coming.is_empty() {
            self.ask(end, LONG_BLOCK_BYTES)?;
        }
        Ok(())
    }
}

pub(crate) fn lock(file: &Mutex<File>) -> MutexGuard<'_, File> {
    file.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read_block(file: &Mutex<File>, start: u64, len: usize, data: &mut Vec<u8>) -> io::Result<()> {
    let mut file = lock(file);
    file.seek(SeekFrom::Start(start))?;
    file.by_ref().take(len as u64).read_to_end(data).map(drop)
}

/// Every reader and writer goes to its place first, so the lock keeps the place, too.
pub(crate) type SharedFile = Arc<Mutex<File>>;

pub(crate) struct PatientFile {
    file: SharedFile,
    size: u64,
    position: u64,
    /// Without it nobody can stop a read, so there is no need for a thread.
    cancel: Option<Cancel>,
    worker: Option<Worker>,
}

impl PatientFile {
    pub(crate) fn new(file: SharedFile, size: u64) -> Self {
        Self {
            file,
            size,
            position: 0,
            cancel: None,
            worker: None,
        }
    }

    pub(crate) fn set_cancel(&mut self, cancel: &Cancel) {
        self.cancel = Some(cancel.clone());
        if self.worker.is_none() {
            // Without a thread the file is read here.
            let file = Arc::clone(&self.file);
            self.worker = Worker::new(move |start, len, data| read_block(&file, start, len, data)).ok();
        }
    }

    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancel.as_ref().is_some_and(Cancel::is_cancelled)
    }
}

impl Read for PatientFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = if let (Some(cancel), Some(worker)) = (&self.cancel, &mut self.worker) {
            if buffer.is_empty() || self.position >= self.size {
                return Ok(0);
            }
            worker.read(self.position, self.size, cancel)?.read(buffer)?
        } else {
            let mut file = lock(&self.file);
            file.seek(SeekFrom::Start(self.position))?;
            file.read(buffer)?
        };
        self.position += read as u64;
        Ok(read)
    }
}

impl Seek for PatientFile {
    fn seek(&mut self, place: SeekFrom) -> io::Result<u64> {
        let place = match place {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(distance) => self.size.checked_add_signed(distance),
            SeekFrom::Current(distance) => self.position.checked_add_signed(distance),
        };
        self.position = place.ok_or(io::ErrorKind::InvalidInput)?;
        Ok(self.position)
    }
}

impl Drop for PatientFile {
    /// Windows neither replaces nor removes a file that the thread still holds.
    fn drop(&mut self) {
        let Some(worker) = self.worker.take().filter(|_| cfg!(windows)) else {
            return;
        };
        drop(worker.questions);
        while !matches!(worker.answers.recv_timeout(WAIT), Err(RecvTimeoutError::Disconnected)) {
            if self.is_cancelled() {
                break;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{thread, time::Instant};

    use super::*;

    #[test]
    fn nobody_waits_for_a_slow_disk_after_a_stop() {
        const DISK_TIME: Duration = Duration::from_secs(3);
        let mut worker = Worker::new(|start, len, data| {
            if start > 0 {
                thread::sleep(DISK_TIME);
            }
            data.resize(len, start as u8);
            Ok(())
        })
        .unwrap();
        let cancel = Cancel::default();
        let size = 1 << 30;
        assert_eq!(worker.read(0, size, &cancel).unwrap()[..3], [0; 3]);
        let start = Instant::now();
        let stopper = cancel.clone();
        threads::run(move || {
            thread::sleep(Duration::from_millis(20));
            stopper.cancel();
        })
        .unwrap();
        worker.read(1 << 29, size, &cancel).unwrap_err();
        assert!(start.elapsed() < DISK_TIME);
    }
}
