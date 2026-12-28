//! How large the new file will be, found out by encoding a few short pieces of the video.

use std::sync::{Mutex, PoisonError};

use super::{
    Place, Transcoding, ahead, no_picture,
    shape::Shape,
    video,
    video::{Feed, Input},
    whole::WholePictures,
};
use crate::{
    control::{Control, Meter, Stage, Unit},
    encode::Rate,
    error::Result,
    video_reader::VideoReader,
};

/// Pieces of a video that is longer than all of them.
const PIECES: usize = 8;
/// Pictures of a piece, some groups of them.
const PICTURES: usize = 40;

/// What a file will be like that is not written yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Estimate {
    /// Of the video alone, to compare with [`old_video_bytes`](Self::old_video_bytes).
    pub new_video_bytes: u64,
    /// Of the old video in the parts that stay.
    pub old_video_bytes: u64,
    /// Of the whole new file.
    pub file_bytes: u64,
}

/// What came out of the pieces.
#[derive(Debug, Clone, Copy, Default)]
struct Sample {
    /// Pictures at the start of a piece, which are coded alone.
    first_bytes: u64,
    firsts: u64,
    other_bytes: u64,
    others: u64,
}

/// What a picture takes on average in a piece.
#[derive(Debug, Clone, Copy)]
struct Means {
    old: f64,
    new: f64,
}

/// How much more or less the new video takes than its pieces tell, as the sizes of the old one are known everywhere: a line
/// through the pieces says how closely the new sizes follow them.
fn correction(pieces: &[Means], old_mean: f64) -> f64 {
    let mean = |of: fn(&Means) -> f64| pieces.iter().map(of).sum::<f64>() / pieces.len().max(1) as f64;
    let (old, new) = (mean(|means| means.old), mean(|means| means.new));
    if old <= 0.0 || new <= 0.0 {
        return 1.0;
    }
    let spread: f64 = pieces.iter().map(|means| (means.old - old).powi(2)).sum();
    let common: f64 = pieces.iter().map(|means| (means.old - old) * (means.new - new)).sum();
    let slope = if spread > 0.0 { common / spread } else { 0.0 };
    // nothing suggests that it follows more than in proportion, or the other way round
    1.0 + slope.clamp(0.0, new / old) * (old_mean - old) / new
}

impl Sample {
    const fn add(&mut self, piece: Self) {
        self.first_bytes += piece.first_bytes;
        self.firsts += piece.firsts;
        self.other_bytes += piece.other_bytes;
        self.others += piece.others;
    }

    fn mean(&self) -> f64 {
        (self.first_bytes + self.other_bytes) as f64 / (self.firsts + self.others).max(1) as f64
    }

    /// Bytes of a video with so many pictures.
    fn scaled_to(&self, pictures: u64, keyframe_interval: u32) -> f64 {
        let average = |bytes: u64, count: u64| bytes as f64 / count.max(1) as f64;
        let alone = pictures.div_ceil(u64::from(keyframe_interval.max(1)));
        let first = average(self.first_bytes, self.firsts);
        let other = if self.others == 0 {
            first
        } else {
            average(self.other_bytes, self.others)
        };
        first * alone as f64 + other * pictures.saturating_sub(alone) as f64
    }
}

impl Transcoding<'_> {
    /// How large the new file will be. For a bit rate or a size that is known at once, for a quality about 300 pictures from
    /// the whole video are encoded, which takes a small part of the time that [`save`](Self::save) needs for a long one.
    pub fn estimate(&self, control: &Control) -> Result<Estimate> {
        let encode_pieces = |rate: Rate| -> Result<u64> {
            let (sample, correction) = self.sample(rate, control)?;
            let bytes = sample.scaled_to(self.makeup.pictures, self.options.keyframe_interval);
            Ok((bytes * correction).round() as u64)
        };
        let new_video_bytes = match self.rate {
            Rate::Bitrate(bits) => self.makeup.bytes(bits),
            Rate::Capped { quality, max_bitrate } => encode_pieces(quality.into())?.min(self.makeup.bytes(max_bitrate)),
            rate => encode_pieces(rate)?,
        };
        control.finish();
        Ok(Estimate {
            new_video_bytes,
            old_video_bytes: self.source.bytes,
            file_bytes: new_video_bytes + self.makeup.beside_video(),
        })
    }

    /// What the pieces take, and the factor that corrects it.
    fn sample(&self, rate: Rate, control: &Control) -> Result<(Sample, f64)> {
        let mut job = Transcoding {
            rate,
            correction: 1.0,
            ..self.clone()
        };
        job.options.only_smaller = false;
        // nothing limits the bits of the pieces
        job.options.decoder_buffer = None;
        // the pieces lie anywhere, and counting to them would mean to decode all before; which pictures they get hardly matters
        let knows_whole_pictures = ahead::knows_pictures(self.data, &self.source);
        job.source.has_decoding_times = false;
        let places = self.source.places(&self.plan);
        let pieces = pieces(&places, &self.source.times);
        let total = pieces.len() * PICTURES * self.source.multiple() as usize;
        let meter = control.stage(Stage::Encoding, Unit::Pictures, total as u64, 1.0);
        let all = Mutex::new(Ok((Sample::default(), Vec::new())));
        self.options.threads.run(pieces, |piece| {
            let old = self.source.mean_bytes(std::slice::from_ref(&piece));
            let result = job.encode_piece(piece, knows_whole_pictures, control, &meter);
            let mut all = all.lock().unwrap_or_else(PoisonError::into_inner);
            match (&mut *all, result) {
                (Ok((sample, means)), Ok(piece)) => {
                    sample.add(piece);
                    if piece.firsts > 0 {
                        means.push(Means { old, new: piece.mean() });
                    }
                }
                (Ok(_), Err(error)) => *all = Err(error),
                (Err(_), _) => {}
            }
        });
        let (sample, means) = all.into_inner().unwrap_or_else(PoisonError::into_inner)?;
        if sample.firsts == 0 {
            return Err(no_picture());
        }
        // of a short video all is known
        let is_whole = self.source.pictures_of(&self.plan) <= PIECES * PICTURES;
        let correction = if is_whole {
            1.0
        } else {
            correction(&means, self.source.mean_bytes(&places))
        };
        Ok((sample, correction))
    }

    fn encode_piece(
        &self,
        piece: Place,
        knows_whole_pictures: bool,
        control: &Control,
        meter: &Meter,
    ) -> Result<Sample> {
        let helpers = self.options.threads.borrow_all();
        let threads = helpers.with_own();
        let shape = Shape::of(&self.options, &self.source);
        std::thread::scope(|scope| {
            let mut reader =
                VideoReader::of_track(self.data, self.source.track.id, self.options.limits, control.flag())?;
            reader.set_threads(threads);
            let whole_pictures = if knows_whole_pictures {
                WholePictures::open(
                    self.data,
                    &self.source,
                    self.options.deinterlacing,
                    self.options.limits,
                    control.flag(),
                )?
            } else {
                None
            };
            let input = Input {
                reader,
                messages: None,
                whole_pictures,
            };
            let decoded = video::decode(scope, input, &self.options, &self.source, &[piece], shape);
            // a damaged place has no pictures to tell anything
            let Some(mut feed) = Feed::start(decoded, self, threads, meter)? else {
                return Ok(Sample::default());
            };
            let mut sample = Sample::default();
            while let Some(packet) = feed.next_before(f64::INFINITY)? {
                let bytes = packet.data.len() as u64;
                sample.add(if sample.firsts == 0 {
                    Sample {
                        first_bytes: bytes,
                        firsts: 1,
                        ..Sample::default()
                    }
                } else {
                    Sample {
                        other_bytes: bytes,
                        others: 1,
                        ..Sample::default()
                    }
                });
            }
            Ok(sample)
        })
    }
}

/// The middles of equal parts, all of the pictures when there are not more.
fn pieces(places: &[Place], times: &[i64]) -> Vec<Place> {
    let is_kept = |time: &&i64| places.iter().any(|place| place.old.contains(time));
    let kept: Vec<i64> = times.iter().filter(is_kept).copied().collect();
    if kept.len() <= PIECES * PICTURES {
        return places.to_vec();
    }
    // not from the very start to the very end, as titles and credits would count for more than they take
    let starts = (0..PIECES).map(|index| ((2 * index + 1) * kept.len() / (2 * PIECES)).saturating_sub(PICTURES / 2));
    let pieces = starts.filter_map(|start| {
        let start = *kept.get(start)?;
        let place = places.iter().find(|place| place.old.contains(&start))?;
        let count = times.partition_point(|&time| time < start) + PICTURES;
        let end = times.get(count).copied().unwrap_or(i64::MAX).min(place.old.end);
        Some(Place {
            old: start..end,
            start: 0,
        })
    });
    pieces.collect()
}

#[cfg(test)]
mod tests {
    use super::{Means, correction};

    #[test]
    fn follows_the_old_sizes_as_far_as_the_pieces_do() {
        let check = |pieces: &[(f64, f64)], old_mean: f64, wanted: f64| {
            let pieces: Vec<_> = pieces.iter().map(|&(old, new)| Means { old, new }).collect();
            let found = correction(&pieces, old_mean);
            assert!((found - wanted).abs() < 1e-9, "{found} instead of {wanted}");
        };
        let in_proportion = [(100.0, 10.0), (200.0, 20.0), (300.0, 30.0)];
        check(&in_proportion, 100.0, 0.5);
        check(&in_proportion, 250.0, 1.25);
        check(&[(100.0, 20.0), (200.0, 20.0)], 50.0, 1.0);
        check(&[(100.0, 30.0), (200.0, 10.0)], 50.0, 1.0);
        check(&[(100.0, 0.0), (200.0, 90.0)], 75.0, 0.5);
        check(&[(100.0, 7.0)], 50.0, 1.0);
        check(&[], 50.0, 1.0);
    }
}
