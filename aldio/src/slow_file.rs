//! A new file that a thread of its own writes. The system lets a program wait for seconds inside a single write when the disk cannot keep up, and nothing can stop it there; whoever waits for a thread can stop waiting.

use std::{
    cell::OnceCell,
    collections::VecDeque,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError, Sender, channel},
    },
    time::Duration,
};

use crate::{
    control::{Cancel, remove},
    error::{Error, Result},
    source::patient::{PatientFile, SharedFile, lock},
    threads,
};

/// Bytes that are written at once.
const PIECE_BYTES: usize = 1 << 18;
/// Pieces that may wait for the disk.
const MOST_WAITING: usize = 8;
const WAIT: Duration = Duration::from_millis(5);

struct Piece {
    offset: u64,
    data: Vec<u8>,
}

pub(crate) struct SlowFile {
    file: SharedFile,
    /// Reads what was written, until something else is written.
    reader: Option<PatientFile>,
    cancel: Cancel,
    pieces: Sender<Piece>,
    /// Buffers that are written, to be used again.
    written: Receiver<io::Result<Vec<u8>>>,
    waiting: usize,
    spare: VecDeque<Vec<u8>>,
    /// Tells the thread to leave out what still waits.
    is_dropped: Arc<AtomicBool>,
    /// What follows at `start` and was not handed over yet.
    buffer: Vec<u8>,
    start: u64,
    len: u64,
}

/// Runs what writes a new file. The file must not exist, and it only stays when `is_kept` says so.
pub(crate) fn create_file<T>(
    path: &Path,
    cancel: &Cancel,
    write: impl FnOnce(&dyn Fn() -> Result<SlowFile>) -> Result<T>,
    is_kept: impl FnOnce(&T) -> bool,
) -> Result<T> {
    let created = OnceCell::new();
    let create = || {
        let file = File::options().read(true).write(true).create_new(true).open(path);
        let failed = |error| Error::io(format!("cannot create {path:?}"), error);
        let file = file.map_err(failed)?;
        SlowFile::new(created.get_or_init(|| file), cancel.clone()).map_err(failed)
    };
    let result = write(&create);
    let is_kept = result.as_ref().is_ok_and(is_kept);
    if let Some(file) = created.into_inner().filter(|_| !is_kept) {
        let removed = remove(path.to_path_buf(), file, cancel);
        removed.map_err(|error| Error::io(format!("cannot remove {path:?}"), error))?;
    }
    result
}

impl SlowFile {
    /// For an empty file. Every wait for the disk ends when `cancel` says so, with an error.
    pub(crate) fn new(file: &File, cancel: Cancel) -> io::Result<Self> {
        let (pieces, work) = channel::<Piece>();
        let (done, written) = channel();
        let is_dropped = Arc::new(AtomicBool::new(false));
        let file: SharedFile = Arc::new(Mutex::new(file.try_clone()?));
        let out = Arc::clone(&file);
        let is_over = Arc::clone(&is_dropped);
        threads::run(move || {
            for Piece { offset, mut data } in work {
                if is_over.load(Ordering::Relaxed) {
                    break;
                }
                let mut out = lock(&out);
                let result = out.seek(SeekFrom::Start(offset)).and_then(|_| out.write_all(&data));
                drop(out);
                data.clear();
                if done.send(result.map(|()| data)).is_err() {
                    break;
                }
            }
        })?;
        Ok(Self {
            file,
            reader: None,
            cancel,
            pieces,
            written,
            waiting: 0,
            spare: VecDeque::new(),
            is_dropped,
            buffer: Vec::with_capacity(PIECE_BYTES),
            start: 0,
            len: 0,
        })
    }

    fn position(&self) -> u64 {
        self.start + self.buffer.len() as u64
    }

    /// Waits until at most `most` pieces are left.
    fn wait_for(&mut self, most: usize) -> io::Result<()> {
        while self.waiting > most {
            match self.written.recv_timeout(WAIT) {
                Ok(result) => {
                    self.waiting -= 1;
                    self.spare.push_back(result?);
                }
                Err(RecvTimeoutError::Disconnected) => return Err(io::Error::other("the thread that writes is gone")),
                // Not `Interrupted`, after which the caller would try again.
                Err(RecvTimeoutError::Timeout) if self.cancel.is_cancelled() => {
                    return Err(io::Error::other("cancelled"));
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
        Ok(())
    }

    fn hand_over(&mut self) -> io::Result<()> {
        if self.buffer.is_empty() {
            return Ok(());
        }
        self.wait_for(MOST_WAITING - 1)?;
        let next = self
            .spare
            .pop_front()
            .unwrap_or_else(|| Vec::with_capacity(PIECE_BYTES));
        let offset = self.start;
        self.start = self.position();
        let data = std::mem::replace(&mut self.buffer, next);
        self.pieces
            .send(Piece { offset, data })
            .map_err(|_| io::Error::other("the thread that writes is gone"))?;
        self.waiting += 1;
        Ok(())
    }
}

impl Drop for SlowFile {
    fn drop(&mut self) {
        self.is_dropped.store(true, Ordering::Relaxed);
    }
}

impl Write for SlowFile {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.reader = None;
        if self.buffer.len() >= PIECE_BYTES {
            self.hand_over()?;
        }
        let room = PIECE_BYTES - self.buffer.len();
        let taken = data.get(..room).unwrap_or(data);
        self.buffer.extend_from_slice(taken);
        self.len = self.len.max(self.position());
        Ok(taken.len())
    }

    /// Afterwards everything is in the file, though not on the disk.
    fn flush(&mut self) -> io::Result<()> {
        self.hand_over()?;
        self.wait_for(0)
    }
}

impl Seek for SlowFile {
    fn seek(&mut self, place: SeekFrom) -> io::Result<u64> {
        let place = match place {
            SeekFrom::Start(offset) => Some(offset),
            SeekFrom::End(distance) => self.len.checked_add_signed(distance),
            SeekFrom::Current(distance) => self.position().checked_add_signed(distance),
        };
        let place = place.ok_or(io::ErrorKind::InvalidInput)?;
        if place != self.position() {
            self.hand_over()?;
            self.start = place;
        }
        Ok(place)
    }
}

impl Read for SlowFile {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        self.flush()?;
        let reader = self.reader.get_or_insert_with(|| {
            let mut reader = PatientFile::new(Arc::clone(&self.file), self.len);
            reader.set_cancel(&self.cancel);
            reader
        });
        reader.seek(SeekFrom::Start(self.start))?;
        let read = reader.read(buffer)?;
        self.start += read as u64;
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn it_reads_what_was_written() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tmp/test_out");
        fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("slow_{}", std::process::id()));
        let options = File::options().read(true).write(true).create_new(true).open(&path);
        let mut file = SlowFile::new(&options.unwrap(), Cancel::default()).unwrap();
        let mut expected: Vec<_> = (0..5 * PIECE_BYTES + 77).map(|index| (index / 3) as u8).collect();
        for piece in expected.chunks(10_007) {
            file.write_all(piece).unwrap();
        }
        file.seek(SeekFrom::Start(100)).unwrap();
        file.write_all(b"other").unwrap();
        expected[100..105].copy_from_slice(b"other");
        assert_eq!(file.seek(SeekFrom::End(0)).unwrap(), expected.len() as u64);
        file.write_all(b"end").unwrap();
        expected.extend(b"end");
        file.seek(SeekFrom::Start(3)).unwrap();
        let mut found = [0; 2];
        file.read_exact(&mut found).unwrap();
        assert_eq!(found, expected[3..5]);
        file.write_all(b"new").unwrap();
        expected[5..8].copy_from_slice(b"new");
        file.seek(SeekFrom::Start(3)).unwrap();
        let mut found = Vec::new();
        file.read_to_end(&mut found).unwrap();
        assert!(found == expected[3..]);
        file.flush().unwrap();
        assert!(fs::read(&path).unwrap() == expected);
        fs::remove_file(path).unwrap();
    }
}
