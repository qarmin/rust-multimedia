//! The part of a hardware encoder that does not depend on the driver: which pictures are key pictures, how coarse each one
//! is, and when the driver is waited for.
//!
//! Pictures are predicted from the one before only, so packets come in the order of the pictures.

use std::{borrow::Cow, collections::VecDeque};

use crate::{
    decoders::common::error::{Error as DriverError, Result},
    encoders::common::{
        Codec, Cuts, EncodedPacket, EncoderConfig, Error, Frame, Look, MAX_QP, RateControl, VideoEncoder, check_frame,
    },
    hw::{guard::Guard, upload::Samples},
};

/// Pictures that the hardware may still work on while more are sent, so that nobody waits for each.
pub(crate) const IN_FLIGHT: usize = 3;
/// How many times as large as another a key picture is expected to be.
const KEY_WEIGHT: f64 = 4.0;
/// Key pictures are finer, since all behind them are predicted from their samples.
const KEY_QP_DROP: f64 = 4.0;
/// Drivers take 0 for lossless or for a quantiser that they may choose.
const FINEST_QP: f64 = 1.0;

/// What the driver has to know about a picture besides its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Planned {
    /// Pictures before this one.
    pub(crate) number: u64,
    /// Pictures since the last one that can be decoded alone, 0 for such a one.
    pub(crate) since_key: u32,
    /// Pictures before this one that can be decoded alone.
    pub(crate) keys_before: u32,
    /// On the scale of H.264 and HEVC.
    pub(crate) qp: u8,
    /// Of the whole stream.
    pub(crate) look: Look,
}

impl Planned {
    pub(crate) const fn is_key(&self) -> bool {
        self.since_key == 0
    }
}

/// A driver with the surfaces of one stream.
pub(crate) trait Engine {
    fn codec(&self) -> Codec;

    /// The record that a container stores about the stream.
    fn codec_config(&self, look: Look) -> Vec<u8>;

    /// Starts to encode a picture. There are never more than [`IN_FLIGHT`] that were not read.
    fn encode(&mut self, samples: Samples<'_>, picture: &Planned) -> Result<()>;

    /// Waits for the oldest picture that was not read and returns its packet as containers hold it.
    fn read(&mut self) -> Result<Vec<u8>>;
}

pub(crate) struct HardwareEncoder<E> {
    engine: E,
    config: EncoderConfig,
    /// `None` when the quality alone decides.
    rate: Option<RateControl>,
    look: Look,
    sent: u64,
    since_key: u32,
    keys: u32,
    cuts: Cuts,
    /// For each picture that was not read, whether it is a key picture.
    waiting: VecDeque<bool>,
    received: i64,
    ready: VecDeque<EncodedPacket>,
    /// The stream has a hole after a failure, so that is final.
    failure: Option<Error>,
    /// Dropped last, as closing the driver can crash too.
    _guard: Guard,
}

impl<E: Engine> HardwareEncoder<E> {
    pub(crate) fn new(engine: E, config: EncoderConfig, guard: Guard) -> Self {
        let budget = config.budget();
        Self {
            engine,
            config,
            rate: budget.map(|budget| RateControl::new(budget, config.frame_duration, KEY_WEIGHT)),
            look: Look::default(),
            sent: 0,
            since_key: 0,
            keys: 0,
            cuts: Cuts::default(),
            waiting: VecDeque::new(),
            received: 0,
            ready: VecDeque::new(),
            failure: None,
            _guard: guard,
        }
    }

    fn guarded(&mut self, action: impl FnOnce(&mut Self) -> Result<()>) -> Result<(), Error> {
        if let Some(failure) = &self.failure {
            return Err(failure.clone());
        }
        let result = action(self).map_err(|error| match error {
            DriverError::Unsupported(reason) => Error::Unsupported(reason),
            error => Error::Unsupported(error.to_string()),
        });
        self.failure = result.clone().err();
        result
    }

    fn quantiser(&self, is_key: bool) -> u8 {
        let usual = self
            .rate
            .as_ref()
            .map_or_else(|| self.config.rate.quality().qp(), RateControl::qp);
        let qp = if is_key { usual - KEY_QP_DROP } else { usual };
        qp.round().clamp(FINEST_QP, MAX_QP) as u8
    }

    fn begins_scene(&mut self, samples: Samples<'_>) -> bool {
        const BITS_COMPARED: u8 = 8;
        let (luma, width, height) = match samples {
            Samples::Shallow(frame) => (Cow::Borrowed(frame.planes[0].as_slice()), frame.width, frame.height),
            Samples::Deep(frame) => {
                let surplus = self.config.bit_depth - BITS_COMPARED;
                let luma = frame.planes[0].iter().map(|&sample| (sample >> surplus) as u8);
                (Cow::Owned(luma.collect()), frame.width, frame.height)
            }
        };
        self.cuts
            .next((&luma, width as usize), (width as usize, height as usize))
    }

    fn encode(&mut self, samples: Samples<'_>, look: Look) -> Result<()> {
        if self.sent == 0 {
            self.look = look;
        }
        while self.waiting.len() >= IN_FLIGHT {
            self.read()?;
        }
        if self.begins_scene(samples) {
            self.since_key = 0;
        }
        let picture = Planned {
            number: self.sent,
            since_key: self.since_key,
            keys_before: self.keys,
            qp: self.quantiser(self.since_key == 0),
            look: self.look,
        };
        self.engine.encode(samples, &picture)?;
        self.waiting.push_back(picture.is_key());
        self.keys += u32::from(picture.is_key());
        self.since_key = (self.since_key + 1) % self.config.keyframe_interval.max(1);
        self.sent += 1;
        if self.sent == 1 {
            // a driver that cannot do it after all says so while software can still take over
            self.read()?;
        }
        Ok(())
    }

    fn read(&mut self) -> Result<()> {
        let Some(key) = self.waiting.pop_front() else {
            return Ok(());
        };
        let data = self.engine.read()?;
        if let Some(rate) = &mut self.rate {
            rate.update(data.len(), key);
        }
        self.ready.push_back(EncodedPacket {
            pts: self.received,
            dts: self.received,
            key,
            data,
        });
        self.received += 1;
        Ok(())
    }
}

const fn look_of<S>(frame: &Frame<S>) -> Look {
    Look::of_colors(frame.full_range, frame.color_codes)
}

impl<E: Engine> VideoEncoder for HardwareEncoder<E> {
    fn codec(&self) -> Codec {
        self.engine.codec()
    }

    fn codec_config(&self) -> Vec<u8> {
        self.engine.codec_config(self.look)
    }

    fn send(&mut self, frame: &Frame) -> Result<(), Error> {
        check_frame(frame, &self.config)?;
        self.guarded(|encoder| encoder.encode(Samples::Shallow(frame), look_of(frame)))
    }

    fn send_deep(&mut self, frame: &Frame<u16>) -> Result<(), Error> {
        check_frame(frame, &self.config)?;
        self.guarded(|encoder| encoder.encode(Samples::Deep(frame), look_of(frame)))
    }

    fn receive(&mut self) -> Option<EncodedPacket> {
        self.ready.pop_front()
    }

    fn flush(&mut self) -> Result<(), Error> {
        self.guarded(|encoder| {
            while !encoder.waiting.is_empty() {
                encoder.read()?;
            }
            Ok(())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        encoders::common::{Quality, Rate},
        hw::decoder::refused,
    };

    /// Writes its plan into the packets.
    #[derive(Default)]
    struct Paper {
        planned: VecDeque<Planned>,
        seen: Vec<Planned>,
        fails_at: Option<u64>,
        packet_size: usize,
    }

    impl Engine for Paper {
        fn codec(&self) -> Codec {
            Codec::H264
        }

        fn codec_config(&self, look: Look) -> Vec<u8> {
            vec![u8::from(look.full_range)]
        }

        fn encode(&mut self, _samples: Samples<'_>, picture: &Planned) -> Result<()> {
            if self.fails_at == Some(picture.number) {
                return Err(refused("it is only paper"));
            }
            self.planned.push_back(*picture);
            self.seen.push(*picture);
            assert!(self.planned.len() <= IN_FLIGHT);
            Ok(())
        }

        fn read(&mut self) -> Result<Vec<u8>> {
            let picture = self.planned.pop_front().ok_or_else(|| refused("nothing to read"))?;
            let mut packet = vec![0; self.packet_size];
            packet.push(picture.number as u8);
            Ok(packet)
        }
    }

    fn encoder(paper: Paper, change: impl FnOnce(&mut EncoderConfig)) -> HardwareEncoder<Paper> {
        let mut config = EncoderConfig::new(16, 16, 25);
        config.keyframe_interval = 4;
        change(&mut config);
        HardwareEncoder::new(paper, config, Guard::of_nothing())
    }

    fn frame() -> Frame {
        Frame {
            width: 16,
            height: 16,
            planes: [vec![1; 256], vec![2; 64], vec![3; 64]],
            full_range: true,
            color_codes: [1; 3],
            alpha: None,
        }
    }

    #[test]
    fn packets_come_in_order_with_their_keys() {
        let mut encoder = encoder(Paper::default(), |_| ());
        encoder.send(&frame()).unwrap();
        assert_eq!(encoder.codec_config(), [1]);
        assert_eq!(encoder.receive().unwrap().data, [0], "the first picture is waited for");
        for _ in 1..10 {
            encoder.send(&frame()).unwrap();
        }
        encoder.flush().unwrap();
        let packets: Vec<_> = std::iter::from_fn(|| encoder.receive()).collect();
        let told: Vec<_> = packets.iter().map(|packet| (packet.pts, packet.key)).collect();
        assert_eq!(
            told,
            (1..10).map(|number| (number, number % 4 == 0)).collect::<Vec<_>>()
        );
        assert!(packets.iter().all(|packet| packet.data == [packet.pts as u8]));
        let keys: Vec<_> = encoder.engine.seen.iter().map(|picture| picture.keys_before).collect();
        assert_eq!(keys, [0, 1, 1, 1, 1, 2, 2, 2, 2, 3]);
    }

    #[test]
    fn quality_and_bit_rate_set_the_quantiser() {
        let quality = Quality::nearest(60);
        let mut fixed = encoder(Paper::default(), |config| config.rate = Rate::Quality(quality));
        let paper = Paper {
            packet_size: 50_000,
            ..Paper::default()
        };
        let mut limited = encoder(paper, |config| config.rate = Rate::Bitrate(100_000));
        for _ in 0..12 {
            fixed.send(&frame()).unwrap();
            limited.send(&frame()).unwrap();
        }
        let usual = quality.qp().round() as u8;
        let seen = &fixed.engine.seen;
        assert!(
            seen.iter()
                .filter(|picture| !picture.is_key())
                .all(|picture| picture.qp == usual)
        );
        assert!(
            seen.iter()
                .filter(|picture| picture.is_key())
                .all(|picture| picture.qp + 4 == usual)
        );
        let seen = &limited.engine.seen;
        assert!(
            seen[11].qp > seen[1].qp,
            "pictures that are too large make the next ones coarser"
        );
    }

    #[test]
    fn a_new_scene_begins_with_a_key_picture() {
        const SIDE: usize = 64;
        let mut encoder = encoder(Paper::default(), |config| {
            (config.width, config.height) = (SIDE as u32, SIDE as u32);
        });
        let slope = |index: usize| (index % SIDE + index / SIDE) as u8;
        let other_slope = |index| u8::MAX - slope(index);
        for number in 0..9 {
            let luma = (0..SIDE * SIDE).map(|index| if number < 2 { slope(index) } else { other_slope(index) });
            let picture = Frame {
                width: SIDE as u32,
                height: SIDE as u32,
                planes: [luma.collect(), vec![2; SIDE * SIDE / 4], vec![3; SIDE * SIDE / 4]],
                ..frame()
            };
            encoder.send(&picture).unwrap();
        }
        let keys = encoder.engine.seen.iter().filter(|picture| picture.is_key());
        assert_eq!(keys.map(|picture| picture.number).collect::<Vec<_>>(), [0, 2, 6]);
    }

    #[test]
    fn a_failure_is_final() {
        let paper = Paper {
            fails_at: Some(2),
            ..Paper::default()
        };
        let mut encoder = encoder(paper, |_| ());
        encoder.send(&frame()).unwrap();
        encoder.send(&frame()).unwrap();
        encoder.send(&frame()).unwrap_err();
        encoder.send(&frame()).unwrap_err();
        encoder.flush().unwrap_err();
    }
}
