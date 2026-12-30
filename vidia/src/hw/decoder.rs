//! The part of a hardware decoder that does not depend on the driver: it follows the steps of the parser.

use std::collections::VecDeque;

use crate::{
    decoders::common::{
        VideoDecoder,
        accelerated::{PicturePlanner, ShownPicture, Step},
        error::{Error, Result},
        media::{Frame, Packet},
    },
    hw::guard::Guard,
};

/// Pictures that the hardware may still work on while more packets are sent, so that nobody waits for each.
const IN_FLIGHT: usize = 3;
/// Pictures that wait to be copied, and one that is being decoded.
pub(crate) const SURFACES_IN_FLIGHT: u32 = IN_FLIGHT as u32 + 1;

/// A driver with the surfaces of one stream.
pub(crate) trait Engine<Job> {
    /// Starts to decode a picture.
    fn decode(&mut self, job: &Job) -> Result<()>;

    /// Waits until the picture is decoded and copies it.
    fn read(&mut self, shown: &ShownPicture) -> Result<Frame>;

    /// Nothing needs the surface any more.
    fn release(&mut self, surface: u32);
}

pub(crate) struct HardwareDecoder<P, E> {
    planner: P,
    engine: E,
    /// Pictures that were not read yet.
    waiting: VecDeque<ShownPicture>,
    /// Surfaces that the parser is done with, but one of these pictures is not.
    unused: Vec<u32>,
    ready: VecDeque<Frame>,
    /// Dropped last, as closing the driver can crash too.
    _guard: Guard,
}

impl<P: PicturePlanner, E: Engine<P::Job>> HardwareDecoder<P, E> {
    pub(crate) const fn new(planner: P, engine: E, guard: Guard) -> Self {
        Self {
            planner,
            engine,
            waiting: VecDeque::new(),
            unused: Vec::new(),
            ready: VecDeque::new(),
            _guard: guard,
        }
    }

    /// The result of the parser together with those of the driver, whose failure counts more: software can replace it.
    ///
    /// A packet of VP9 or AV1 may bring many pictures. Those before are read and released in between, as there are only
    /// [`SURFACES_IN_FLIGHT`] surfaces more than the stream itself needs.
    fn follow(&mut self, parsed: Result<()>, in_flight: usize) -> Result<()> {
        let mut driven = Ok(());
        while let Some(step) = self.planner.next_step() {
            match step {
                Step::Decode(job) => driven = driven.and(self.engine.decode(&job)),
                Step::Show(shown) => {
                    self.waiting.push_back(shown);
                    driven = driven.and(self.finish(in_flight));
                }
                Step::Release(surface) => {
                    self.unused.push(surface);
                    self.release_unused();
                }
            }
        }
        driven.and(self.finish(in_flight)).and(parsed)
    }

    /// Reads pictures until only so many are left.
    fn finish(&mut self, in_flight: usize) -> Result<()> {
        let mut result = Ok(());
        while self.waiting.len() > in_flight {
            let Some(picture) = self.waiting.pop_front() else { break };
            match self.engine.read(&picture) {
                Ok(frame) => self.ready.push_back(frame),
                Err(error) => result = result.and(Err(error)),
            }
            self.release_unused();
        }
        result
    }

    fn release_unused(&mut self) {
        let Self {
            engine,
            waiting,
            unused,
            ..
        } = self;
        unused.retain(|&surface| {
            let is_waited_for = waiting.iter().any(|picture| picture.surface == surface);
            if !is_waited_for {
                engine.release(surface);
            }
            is_waited_for
        });
    }
}

impl<P: PicturePlanner, E: Engine<P::Job>> VideoDecoder for HardwareDecoder<P, E> {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        let parsed = self.planner.send(packet);
        self.follow(parsed, IN_FLIGHT)
    }

    fn receive(&mut self) -> Option<Frame> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<()> {
        let parsed = self.planner.flush();
        self.follow(parsed, 0)
    }
}

/// The video may be fine, but the hardware or its driver does not take it.
pub(crate) fn refused(what: impl std::fmt::Display) -> Error {
    Error::Unsupported(format!("hardware: {what}"))
}

#[cfg(test)]
mod tests {
    use std::{borrow::Cow, collections::BTreeSet};

    use super::*;
    use crate::decoders::common::{
        accelerated::FrameShape,
        media::{Chroma, ColorInfo, Plane},
    };

    /// Every packet ends with a picture that is shown at once and not needed when the next one comes.
    #[derive(Default)]
    struct Pictures {
        count: u32,
        /// Pictures in front of it that are never shown.
        hidden: u32,
        steps: VecDeque<Step<u32>>,
    }

    impl PicturePlanner for Pictures {
        type Job = u32;

        fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
            for _ in 0..self.hidden {
                self.count += 1;
                self.steps.push_back(Step::Decode(self.count));
                self.steps.push_back(Step::Release(self.count));
            }
            self.count += 1;
            self.steps.push_back(Step::Decode(self.count));
            self.steps.push_back(Step::Show(ShownPicture {
                surface: self.count,
                shape: FrameShape {
                    left: 0,
                    top: 0,
                    width: 1,
                    height: 1,
                    chroma: Chroma::Monochrome,
                    bit_depth: 8,
                    color: ColorInfo::default(),
                    pixel_aspect: None,
                },
                pts: packet.pts,
                damaged: false,
                only: None,
            }));
            self.steps.push_back(Step::Release(self.count));
            Ok(())
        }

        fn next_step(&mut self) -> Option<Step<u32>> {
            self.steps.pop_front()
        }

        fn flush(&mut self) -> Result<()> {
            Ok(())
        }
    }

    #[derive(Default)]
    struct Memory {
        held: BTreeSet<u32>,
        most: usize,
        fails_at: Option<u32>,
    }

    impl Engine<u32> for Memory {
        fn decode(&mut self, job: &u32) -> Result<()> {
            if self.fails_at == Some(*job) {
                return Err(refused("no more pictures"));
            }
            self.held.insert(*job);
            self.most = self.most.max(self.held.len());
            Ok(())
        }

        fn read(&mut self, shown: &ShownPicture) -> Result<Frame> {
            if !self.held.contains(&shown.surface) {
                return Err(refused("nothing was decoded"));
            }
            Ok(Frame {
                width: 1,
                height: 1,
                chroma: Chroma::Monochrome,
                bit_depth: 8,
                color: ColorInfo::default(),
                pixel_aspect: None,
                pts: shown.pts,
                damaged: false,
                lost_blocks: None,
                planes: [Plane::U8(vec![0]), Plane::U8(Vec::new()), Plane::U8(Vec::new())],
                alpha: None,
            })
        }

        fn release(&mut self, surface: u32) {
            self.held.remove(&surface);
        }
    }

    fn packet(pts: i64) -> Packet<'static> {
        Packet {
            track: 0,
            offset: 0,
            pts: Some(pts),
            dts: None,
            key: true,
            new_config: None,
            data: Cow::Borrowed(&[]),
        }
    }

    #[test]
    fn pictures_come_in_order_and_a_few_packets_later() {
        let mut decoder = HardwareDecoder::new(Pictures::default(), Memory::default(), Guard::of_nothing());
        for pts in 0..10 {
            decoder.send(&packet(pts)).unwrap();
            let expected = pts - IN_FLIGHT as i64;
            assert_eq!(
                decoder.receive().and_then(|frame| frame.pts),
                (expected >= 0).then_some(expected)
            );
        }
        decoder.flush().unwrap();
        let rest: Vec<_> = std::iter::from_fn(|| decoder.receive()?.pts).collect();
        assert_eq!(rest, [7, 8, 9]);
        assert!(decoder.engine.held.is_empty());
        assert_eq!(decoder.engine.most, IN_FLIGHT + 1);
    }

    #[test]
    fn hidden_pictures_do_not_wait_for_shown_ones() {
        let planner = Pictures {
            hidden: 9,
            ..Pictures::default()
        };
        let mut decoder = HardwareDecoder::new(planner, Memory::default(), Guard::of_nothing());
        for pts in 0..10 {
            decoder.send(&packet(pts)).unwrap();
        }
        decoder.flush().unwrap();
        assert_eq!(std::iter::from_fn(|| decoder.receive()).count(), 10);
        assert!(decoder.engine.held.is_empty());
        assert_eq!(decoder.engine.most, SURFACES_IN_FLIGHT as usize);
    }

    #[test]
    fn a_failure_of_the_driver_is_told_at_once() {
        let engine = Memory {
            fails_at: Some(2),
            ..Memory::default()
        };
        let mut decoder = HardwareDecoder::new(Pictures::default(), engine, Guard::of_nothing());
        decoder.send(&packet(0)).unwrap();
        assert!(matches!(decoder.send(&packet(1)), Err(Error::Unsupported(_))));
    }
}
