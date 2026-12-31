//! The encoder on a thread of its own, which nobody has to wait for: some take whole groups of pictures at once, and
//! whoever stops the work gets it back before such a group is over.

use std::{
    sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel},
    thread::{self, JoinHandle},
    time::Duration,
};

use crate::{
    encode::{self, EncodedPacket, VideoEncoder},
    error::{Error, Result},
    media::Frame,
};

/// Pictures that may wait for the encoder.
const WAITING: usize = 4;
/// Between two questions whether to stop.
const PATIENCE: Duration = Duration::from_millis(20);

enum Job {
    Picture(Frame),
    End,
}

pub(crate) enum Step {
    /// Before the first packet.
    Settings {
        /// Of the codec.
        config: Vec<u8>,
        /// See [`VideoEncoder::refusal`].
        refusal: Option<String>,
    },
    Packet(EncodedPacket),
    End,
}

/// What the thread tells.
enum Word {
    /// It took a job, so there is room for another one.
    Taken,
    Step(Result<Step>),
}

pub(crate) struct Encoding {
    jobs: SyncSender<Job>,
    words: Receiver<Word>,
    /// Did not fit in yet.
    waiting: Option<Job>,
    /// Dropped last, when the thread sees that nobody needs it.
    ending: Ending,
}

/// Waits for the thread, unless there is none to wait for.
struct Ending(Option<JoinHandle<()>>);

impl Drop for Ending {
    fn drop(&mut self) {
        if let Some(thread) = self.0.take() {
            let _has_panicked = thread.join();
        }
    }
}

struct Worker {
    encoder: Box<dyn VideoEncoder + Send>,
    words: SyncSender<Word>,
}

/// Nobody listens any more.
struct Abandoned;

impl Worker {
    fn tell(&self, word: Word) -> std::result::Result<(), Abandoned> {
        self.words.send(word).map_err(|_| Abandoned)
    }

    fn give(&self, step: Result<Step>) -> std::result::Result<(), Abandoned> {
        self.tell(Word::Step(step))
    }

    fn work(&mut self, jobs: &Receiver<Job>) -> std::result::Result<(), Abandoned> {
        let mut has_told_settings = false;
        while let Ok(job) = jobs.recv() {
            self.tell(Word::Taken)?;
            let is_over = matches!(job, Job::End);
            let result = match job {
                Job::Picture(frame) => self.encoder.send(&frame),
                Job::End => self.encoder.flush(),
            };
            if let Err(error) = result {
                return self.give(Err(error));
            }
            if !has_told_settings {
                has_told_settings = true;
                self.give(Ok(Step::Settings {
                    config: self.encoder.codec_config(),
                    refusal: self.encoder.refusal().map(str::to_owned),
                }))?;
            }
            while let Some(packet) = self.encoder.receive() {
                let packet = encode::as_stored(self.encoder.codec(), packet);
                self.give(Ok(Step::Packet(packet)))?;
            }
            if is_over {
                return self.give(Ok(Step::End));
            }
        }
        Ok(())
    }
}

impl Encoding {
    /// `is_driver` when the encoder may be one of a graphics card. Then the thread ends before this is dropped, which takes
    /// a few pictures at most: a driver crashes when the process ends while it is closed.
    pub(crate) fn start(encoder: Box<dyn VideoEncoder + Send>, is_driver: bool) -> Result<Self> {
        /// Packets that nobody has taken yet; the file is written faster than they come.
        const FINISHED: usize = 64;
        let (jobs, taken) = sync_channel(WAITING);
        let (told, words) = sync_channel(FINISHED);
        let mut worker = Worker { encoder, words: told };
        let thread = thread::Builder::new().name("vidia encoder".to_owned());
        let started = thread.spawn(move || {
            let _is_abandoned = worker.work(&taken);
        });
        let started = started.map_err(|error| Error::Unsupported(format!("another thread: {error}")))?;
        Ok(Self {
            jobs,
            words,
            waiting: None,
            ending: Ending(is_driver.then_some(started)),
        })
    }

    /// Software encodes after all, which nobody has to wait for.
    pub(crate) fn leave_alone(&mut self) {
        self.ending.0 = None;
    }

    /// Only when [`takes_more`](Self::takes_more).
    pub(crate) fn send(&mut self, picture: Option<Frame>) {
        self.waiting = Some(picture.map_or(Job::End, Job::Picture));
        self.push();
    }

    fn push(&mut self) {
        if let Some(job) = self.waiting.take() {
            // one that has failed says so in its steps
            if let Err(TrySendError::Full(job)) = self.jobs.try_send(job) {
                self.waiting = Some(job);
            }
        }
    }

    pub(crate) fn takes_more(&mut self) -> bool {
        self.push();
        self.waiting.is_none()
    }

    /// What is there already.
    pub(crate) fn try_next(&self) -> Option<Result<Step>> {
        self.words.try_iter().find_map(|word| match word {
            Word::Taken => None,
            Word::Step(step) => Some(step),
        })
    }

    /// Waits a moment for more, or until the encoder has room for another picture.
    pub(crate) fn next(&mut self) -> Option<Result<Step>> {
        self.push();
        match self.words.recv_timeout(PATIENCE) {
            Ok(Word::Step(step)) => Some(step),
            Ok(Word::Taken) | Err(RecvTimeoutError::Timeout) => None,
            // it has ended without a word, which is a bug
            Err(RecvTimeoutError::Disconnected) => Some(Err(Error::Unsupported("encoding after a failure".to_owned()))),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::media::{Chroma, ColorInfo, Plane, VideoCodec};

    /// Gives nothing back before the end, like one that looks far ahead.
    struct Hoarder;

    impl VideoEncoder for Hoarder {
        fn codec(&self) -> VideoCodec {
            VideoCodec::H264
        }

        fn codec_config(&self) -> Vec<u8> {
            Vec::new()
        }

        fn send(&mut self, _: &Frame) -> Result<()> {
            Ok(())
        }

        fn receive(&mut self) -> Option<EncodedPacket> {
            None
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn pictures_flow_while_no_packet_comes() {
        const PICTURES: u32 = 2000;
        let picture = Frame {
            width: 2,
            height: 2,
            chroma: Chroma::Monochrome,
            bit_depth: 8,
            color: ColorInfo::default(),
            pixel_aspect: None,
            pts: None,
            damaged: false,
            lost_blocks: None,
            planes: [vec![0; 4], Vec::new(), Vec::new()].map(Plane::U8),
            alpha: None,
        };
        let begin = Instant::now();
        let mut encoding = Encoding::start(Box::new(Hoarder), false).unwrap();
        for _ in 0..PICTURES {
            while !encoding.takes_more() {
                assert!(encoding.next().is_none_or(|step| step.is_ok()));
            }
            encoding.send(Some(picture.clone()));
        }
        while !encoding.takes_more() {
            encoding.next();
        }
        encoding.send(None);
        while !matches!(encoding.next(), Some(Ok(Step::End))) {
            assert!(begin.elapsed() < Duration::from_secs(60), "the end never comes");
        }
        // sleeping whenever the queue is full takes at least this long
        assert!(begin.elapsed() < PATIENCE * (PICTURES / (WAITING as u32 + 1)) / 2);
    }
}
