//! Parameter sets for H.264 streams of x264 that lost theirs: the encoder writes its settings into the first picture,
//! and what they do not say (the size and sometimes the quantiser) is found by decoding that picture.

mod settings;

use std::{
    iter,
    num::NonZeroUsize,
    ops::RangeInclusive,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use memchr::memmem;
use settings::{Attempt, MACROBLOCK, MIN_LOG2_BITS, QP_BASE, Settings};

use crate::decoders::{
    common::{
        error::Result,
        limits::Cancel,
        stream_units::{LENGTH_BYTES, unit_at},
    },
    h264::{
        bits::{Fields, unescape},
        decoder::Decoder,
        decoding::Rules,
        fault::Fault,
    },
};

const SIGNATURE: &[u8] = b"x264 - core";
/// Header of the unit and the message, and the identifier in front of the signature.
const MAX_BEFORE_SIGNATURE: usize = 64;
const MESSAGE_HEADER: u8 = 6;
const IDR_SLICE: u8 = 5;
const NAL_TYPE_MASK: u8 = 0x1F;

/// Widest and tallest picture that is looked for, in macroblocks.
const MAX_COLUMNS: u32 = 540;
const MAX_ROWS: u32 = 288;
const MAX_LOG2_BITS: u32 = 16;
const QP_RANGE: RangeInclusive<i32> = 0..=51;

/// Sizes that need cropping or are so common that they are tried first; portrait ones follow from them.
const COMMON_SIZES: [(u32, u32); 24] = [
    (1920, 1080),
    (1280, 720),
    (3840, 2160),
    (854, 480),
    (852, 480),
    (640, 360),
    (640, 480),
    (720, 576),
    (720, 480),
    (1920, 800),
    (1920, 804),
    (1280, 534),
    (2560, 1440),
    (1440, 1080),
    (1024, 576),
    (960, 540),
    (480, 360),
    (480, 270),
    (426, 240),
    (320, 240),
    (320, 180),
    (4096, 2160),
    (2704, 1520),
    (1366, 768),
];

/// The first picture of the encoder and what it says about the stream.
struct FirstPicture<'a> {
    settings: Settings,
    /// Slices with their length fields.
    slices: &'a [u8],
    frame_num_bits: u32,
}

impl<'a> FirstPicture<'a> {
    fn find(data: &'a [u8]) -> Option<Self> {
        memmem::find_iter(data, SIGNATURE).find_map(|signature| {
            let first = signature.saturating_sub(MAX_BEFORE_SIGNATURE);
            let (start, message) = (first..signature).find_map(|start| {
                let unit = unit_at(data, start)?;
                let is_message = unit.first() == Some(&MESSAGE_HEADER) && start + LENGTH_BYTES + unit.len() > signature;
                is_message.then_some((start, unit))
            })?;
            let settings = Settings::parse(message)?;
            let after = |mut position: usize, kind: u8| {
                while let Some(unit) = unit_at(data, position)
                    && unit.first().is_some_and(|header| header & NAL_TYPE_MASK == kind)
                {
                    position += LENGTH_BYTES + unit.len();
                }
                position
            };
            let begin = after(start, MESSAGE_HEADER);
            let slices = data.get(begin..after(begin, IDR_SLICE))?;
            Some(Self {
                settings,
                slices,
                frame_num_bits: frame_num_bits(unit_at(slices, 0)?, &settings)?,
            })
        })
    }

    /// Decodes the picture with these sets, up to the first fault.
    fn decode(&self, attempt: &Attempt) -> Result<(), Fault> {
        let sets = self.settings.sets(attempt, self.frame_num_bits);
        let mut decoder = Decoder::with_rules(Rules {
            stops_at_fault: true,
            has_no_samples: true,
            ..Rules::default()
        });
        for unit in sets.iter().map(Vec::as_slice).chain(self.units()) {
            decoder.decode(unit, 0, None)?;
        }
        decoder.finish_picture();
        let first = decoder.take_faults().into_iter().next();
        first.map_or(Ok(()), |(fault, _)| Err(fault))
    }

    fn units(&self) -> impl Iterator<Item = &'a [u8]> {
        let mut rest = self.slices;
        iter::from_fn(move || {
            let unit = unit_at(rest, 0)?;
            rest = rest.get(LENGTH_BYTES + unit.len()..)?;
            Some(unit)
        })
    }

    fn passes(&self, attempt: &Attempt) -> bool {
        catch_unwind(AssertUnwindSafe(|| self.decode(attempt))).is_ok_and(|result| result.is_ok())
    }

    /// Whether nothing is wrong with the picture except that the data ends before its last row.
    fn is_only_too_tall(&self, attempt: &Attempt) -> bool {
        catch_unwind(AssertUnwindSafe(|| self.decode(attempt)))
            .is_ok_and(|result| result == Err(Fault::IncompletePicture))
    }

    /// Whether the first rows decode at this width. Most attempts end here, without memory for a whole picture.
    fn fits_width(&self, attempt: &Attempt) -> bool {
        const FIRST_ROWS: u32 = 4 * MACROBLOCK;
        const ENDS_EARLY: [Fault; 3] = [Fault::SurplusData, Fault::SliceOutside, Fault::IncompletePicture];
        let low = Attempt {
            height: FIRST_ROWS,
            ..*attempt
        };
        match catch_unwind(AssertUnwindSafe(|| self.decode(&low))) {
            Ok(result) => result.err().is_none_or(|fault| ENDS_EARLY.contains(&fault)),
            Err(_) => false,
        }
    }

    /// Between a picture that is too low, where the data does not end, and one that is too tall lies the right one.
    fn height_of(&self, attempt: Attempt) -> Option<Attempt> {
        let (mut low, mut high) = (0, MAX_ROWS);
        while high - low > 1 {
            let middle = u32::midpoint(low, high);
            let attempt = Attempt {
                height: middle * MACROBLOCK,
                ..attempt
            };
            if self.passes(&attempt) {
                return Some(attempt);
            }
            *(if self.is_only_too_tall(&attempt) {
                &mut high
            } else {
                &mut low
            }) = middle;
        }
        None
    }
}

/// `frame_num` of the first picture is zero and the one bit of the field after it follows, so the zeros tell its width.
fn frame_num_bits(slice: &[u8], settings: &Settings) -> Option<u32> {
    const HEAD: usize = 16;
    let head = unescape(slice.get(1..HEAD)?);
    let mut fields = Fields::new(&head);
    // first macroblock, type of the slice, number of the picture parameter set
    let numbers = [
        fields.unsigned().ok()?,
        fields.unsigned().ok()?,
        fields.unsigned().ok()?,
    ];
    if numbers.first() != Some(&0) || numbers.last() != Some(&0) {
        return None;
    }
    let zeros = (0..=MAX_LOG2_BITS).take_while(|_| fields.flag() == Ok(false)).count() as u32;
    // of interlaced video the flag of a field is between them, and x264 codes whole frames
    let zeros = zeros - u32::from(settings.interlaced && zeros > 0);
    (MIN_LOG2_BITS..=MAX_LOG2_BITS).contains(&zeros).then_some(zeros)
}

/// Runs the attempts on several threads and returns the first one in their order that passes.
fn first_passing(
    attempts: &[Attempt],
    threads: usize,
    cancel: &Cancel,
    passes: impl Fn(&Attempt) -> bool + Sync,
) -> Result<Option<Attempt>> {
    let next = AtomicUsize::new(0);
    let best = AtomicUsize::new(usize::MAX);
    let work = || {
        loop {
            let index = next.fetch_add(1, Ordering::Relaxed);
            let Some(attempt) = attempts.get(index) else { break };
            if index > best.load(Ordering::Relaxed) || cancel.is_cancelled() {
                break;
            }
            if passes(attempt) {
                best.fetch_min(index, Ordering::Relaxed);
            }
        }
    };
    let available = thread::available_parallelism().map_or(1, NonZeroUsize::get);
    thread::scope(|scope| {
        for _ in 1..threads.min(available) {
            scope.spawn(work);
        }
        work();
    });
    cancel.check()?;
    Ok(attempts.get(best.into_inner()).copied())
}

/// Finds the sequence and the picture parameter set of the first stream of x264 in the file whose first picture is whole.
pub fn guess(data: &[u8], threads: usize, cancel: &Cancel) -> Result<Option<[Vec<u8>; 2]>> {
    let Some(first) = FirstPicture::find(data) else {
        return Ok(None);
    };
    let stated = first.settings.quantiser.unwrap_or(QP_BASE);
    let near = [stated - 1, stated + 1, QP_BASE]
        .into_iter()
        .filter(|quantiser| QP_RANGE.contains(quantiser));
    for (quantisers, finds_width) in [(vec![stated], true), (near.collect(), false)] {
        let grid = |sizes: &[(u32, u32)]| -> Vec<_> {
            let of_format = |format| {
                let of_quantiser = move |&quantiser: &i32| {
                    sizes.iter().map(move |&(width, height)| Attempt {
                        format,
                        quantiser,
                        width,
                        height,
                    })
                };
                quantisers.iter().flat_map(of_quantiser)
            };
            first.settings.formats().into_iter().flat_map(of_format).collect()
        };
        let sizes = COMMON_SIZES
            .iter()
            .flat_map(|&(width, height)| [(width, height), (height, width)]);
        let attempts = grid(&sizes.collect::<Vec<_>>());
        let mut found = first_passing(&attempts, threads, cancel, |attempt| {
            first.fits_width(attempt) && first.passes(attempt)
        })?;
        if found.is_none() && finds_width {
            let height = MAX_ROWS * MACROBLOCK;
            let attempts = grid(
                &(1..=MAX_COLUMNS)
                    .map(|columns| (columns * MACROBLOCK, height))
                    .collect::<Vec<_>>(),
            );
            let of_width = first_passing(&attempts, threads, cancel, |attempt| {
                first.fits_width(attempt) && first.is_only_too_tall(attempt) && first.height_of(*attempt).is_some()
            })?;
            found = of_width.and_then(|attempt| first.height_of(attempt));
        }
        if let Some(attempt) = found {
            return Ok(Some(first.settings.sets(&attempt, first.frame_num_bits)));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::{
        settings::{Format, YUV_444},
        *,
    };

    #[test]
    fn sets_follow_from_the_settings_of_the_encoder() {
        let samples = [
            ("main_cabac_b", Format::new(1, 8)),
            ("high10", Format::new(1, 10)),
            ("high422", Format::new(2, 8)),
            ("high422_cavlc_10bit", Format::new(2, 10)),
            ("gray", Format::new(0, 8)),
            ("high444_cabac", Format::new(YUV_444, 8)),
            ("high444_cavlc_interlaced_10bit", Format::new(YUV_444, 10)),
            ("interlaced_cabac", Format::new(1, 8)),
            ("scaling_matrix", Format::new(1, 8)),
        ];
        for (name, format) in samples {
            let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/corpus/h264/{name}.mp4"));
            let data = fs::read(path).unwrap();
            let first = FirstPicture::find(&data).expect(name);
            let attempt = Attempt {
                format,
                quantiser: first.settings.quantiser.unwrap(),
                width: 176,
                height: 144,
            };
            assert!(first.passes(&attempt), "{name}");
            assert!(first.fits_width(&attempt), "{name}");
            let tall = Attempt {
                height: MAX_ROWS * MACROBLOCK,
                ..attempt
            };
            assert!(first.is_only_too_tall(&tall), "{name}");
            assert_eq!(first.height_of(tall).unwrap().height, 144);
        }
    }
}
