//! A track of sound on its way into the new file.

use std::collections::VecDeque;

use md5::{Digest, Md5};

use crate::{
    codecs::{self, Decoder},
    containers::matroska::{Frame, PacketTiming, Stream, packing::Packing},
    control::Control,
    error::{ErrorKind, Result},
    media::{Codec, Packet, Track, Trim},
    repair::{
        Change, ChangeKind,
        filler::{Filler, filler_of},
    },
    samples::{AudioBuffer, samples_to_time, time_to_samples},
};

pub(super) const NANOSECONDS: i128 = 1_000_000_000;

/// A damaged packet that waits for the next good one.
pub(super) struct Damaged {
    pub(super) frame: Frame,
    pub(super) data: Vec<u8>,
}

/// One track of sound. Samples are those of the coded sound and count from the time 0 of the old file.
pub(super) struct Sound {
    pub(super) track: Track,
    pub(super) number: u64,
    pub(super) rate: u32,
    pub(super) packing: Packing,
    pub(super) timing: PacketTiming,
    /// `None` for codecs that are only copied.
    pub(super) decoder: Option<Box<dyn Decoder>>,
    pub(super) filler: Option<Box<dyn Filler>>,
    /// Where the next packet begins when it is damaged and nothing else tells it.
    pub(super) origin: Option<i64>,
    /// Where the next packet should begin.
    pub(super) expected: Option<i64>,
    /// Samples in the last good packet.
    pub(super) usual: u32,
    pub(super) damaged: Vec<Damaged>,
    /// Place of bytes that are gone or belong to nothing.
    pub(super) lost: Option<u64>,
    /// Samples that were left out so far.
    pub(super) removed: i64,
    pub(super) has_sound: bool,
    /// Packets of TrueHD and MLP are of no use behind a loss until one begins anew.
    #[cfg(feature = "truehd")]
    waits_for_start: bool,
    pub(super) silence_left: i64,
    /// In the gap that is filled.
    pub(super) silent_packets: usize,
    /// Of the copied packets, for codecs that store it, as long as no other ones are among them.
    pub(super) md5: Option<Md5>,
    /// The last copied packets of MP3, in which later ones may begin.
    recent: VecDeque<Vec<u8>>,
    samples: AudioBuffer,
    bytes: Vec<u8>,
}

/// At the lowest bit rates the reservoir of MP3 spans this many frames.
const MAX_RECENT: usize = 32;

impl Sound {
    pub(super) fn new(track: &Track, stream: &Stream, timing: &PacketTiming, control: &Control) -> Result<Self> {
        let decoder = match codecs::open(track, control) {
            Ok(decoder) => Some(decoder),
            Err(error) if error.kind() == ErrorKind::Unsupported => None,
            // Nothing can be played without the description of the codec.
            Err(error) => return Err(error),
        };
        let limit = time_to_samples(control.limits.max_silence, stream.sample_rate);
        Ok(Self {
            track: track.clone(),
            number: stream.number,
            rate: stream.sample_rate,
            packing: stream.packing.clone(),
            timing: timing.clone(),
            filler: decoder.as_ref().and_then(|_| filler_of(track)),
            decoder,
            origin: None,
            expected: None,
            usual: 0,
            damaged: Vec::new(),
            lost: None,
            removed: 0,
            has_sound: false,
            #[cfg(feature = "truehd")]
            waits_for_start: false,
            silence_left: i64::try_from(limit).unwrap_or(i64::MAX),
            silent_packets: 0,
            md5: codecs::stored_md5(track).map(|_| Md5::new()),
            recent: VecDeque::new(),
            samples: AudioBuffer::default(),
            bytes: Vec::new(),
        })
    }

    pub(super) fn samples(&self, nanoseconds: i128) -> i64 {
        let samples = nanoseconds.saturating_mul(i128::from(self.rate)) + NANOSECONDS / 2;
        i64::try_from(samples.div_euclid(NANOSECONDS)).unwrap_or(i64::MAX)
    }

    pub(super) fn duration(&mut self, data: &[u8]) -> Option<u32> {
        self.timing.duration(data, data.len() as u64)
    }

    /// Samples in the damaged packets, as far as they tell.
    pub(super) fn length_of_damaged(&self) -> i64 {
        let mut timing = self.timing.clone();
        let lengths = self.damaged.iter().map(|damaged| {
            let samples = timing.duration(&damaged.data, damaged.data.len() as u64);
            i64::from(samples.unwrap_or(self.usual))
        });
        lengths.sum()
    }

    /// Decodes a packet behind those before. What cannot be judged is right.
    pub(super) fn is_right(&mut self, offset: u64, data: &[u8]) -> Result<bool> {
        #[cfg(feature = "truehd")]
        if matches!(self.track.codec, Codec::TrueHd | Codec::Mlp) {
            let is_start = codecs::truehd::has_sync(data);
            self.waits_for_start = !is_start && (self.waits_for_start || self.lost.is_some());
            if self.waits_for_start {
                return Ok(false);
            }
        }
        let packet = Packet {
            track: 0,
            offset,
            time: None,
            duration: None,
            trim: Trim::default(),
            new_track: None,
            data: data.into(),
        };
        let Some(decoder) = &mut self.decoder else {
            return Ok(true);
        };
        match codecs::judge(&mut **decoder, &packet, &mut self.samples, self.md5.is_some()) {
            Ok(()) => {
                if let Some(md5) = &mut self.md5 {
                    self.bytes.clear();
                    self.samples.write_bytes(&mut self.bytes);
                    md5.update(&self.bytes);
                }
                Ok(true)
            }
            Err(error) if error.is_damage() => {
                self.md5 = None;
                #[cfg(feature = "truehd")]
                {
                    self.waits_for_start = true;
                }
                Ok(false)
            }
            Err(error) if error.kind() == ErrorKind::Unsupported => Ok(true),
            Err(error) => Err(error),
        }
    }

    /// Lets the decoder hear silence, as it will be in the new file.
    pub(super) fn hear_silence(&mut self, frame: &Frame, data: &[u8]) -> Result<()> {
        if !self.is_right(frame.offset, data)?
            && let Some(decoder) = &mut self.decoder
        {
            decoder.reset();
        }
        #[cfg(feature = "truehd")]
        {
            self.waits_for_start = true;
        }
        Ok(())
    }

    pub(super) fn was_copied(&mut self, data: Vec<u8>) {
        if self.track.codec == Codec::Mp3 {
            if self.recent.len() == MAX_RECENT {
                self.recent.pop_front();
            }
            self.recent.push_back(data);
        }
    }

    /// Brings the decoder to where it is in the new file when the damaged packets are left out.
    pub(super) fn go_back(&mut self) -> Result<()> {
        if let Some(decoder) = &mut self.decoder {
            decoder.reset();
        }
        let recent = std::mem::take(&mut self.recent);
        for data in &recent {
            self.is_right(0, data)?;
        }
        self.recent = recent;
        Ok(())
    }

    pub(super) fn change(&self, kind: ChangeKind, offset: Option<u64>, start: i64, samples: i64) -> Change {
        let time = |samples: i64| samples_to_time(u64::try_from(samples).unwrap_or(0), self.rate);
        Change {
            time: Some(time(start)),
            duration: Some(time(samples)),
            ..Change::new(kind, offset)
        }
    }
}
