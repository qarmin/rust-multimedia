//! Borders around the pictures of a video: black bars, and parts that never change.

use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{Accuracy, Moments, PictureOptions, Viewer, look};
use crate::{
    control::Control,
    error::Result,
    limits::Limits,
    media::{Frame, Track},
    rgb::RgbImage,
    threads::Threads,
    video_reader::VideoReader,
};

/// A rectangle of the picture as it is encoded, before it is rotated for the screen. Encoders keep it on even borders,
/// so that colours stay in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Crop {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[non_exhaustive]
pub enum BorderKind {
    /// Bars that are black in every picture.
    #[default]
    Black,
    /// Whatever stays the same through the whole video, black or not.
    Still,
}

#[derive(Debug, Clone)]
pub struct BorderOptions {
    pub kind: BorderKind,
    /// Pictures to look at; the longer the video, the more of them, up to this many.
    pub max_pictures: usize,
    /// Largest value of red, green or blue that is still black, or largest change that is none.
    pub tolerance: u8,
    /// Share of a row or a column that has to belong to the border, 1 for all of it. The rest may be noise or a logo.
    pub min_share: f32,
    /// Borders of fewer pixels are left alone.
    pub min_size: u32,
    pub limits: Limits,
    pub control: Control,
    pub threads: Threads,
}

impl Default for BorderOptions {
    fn default() -> Self {
        Self {
            kind: BorderKind::default(),
            max_pictures: 30,
            tolerance: 32,
            min_share: 0.9,
            min_size: 4,
            limits: Limits::default(),
            control: Control::default(),
            threads: Threads::default(),
        }
    }
}

/// Finds what is inside of the borders, `None` when there are none or when nothing else is to be seen.
pub fn find_borders(data: &[u8], options: &BorderOptions) -> Result<Option<Crop>> {
    const FEWEST: usize = 5;
    const SECONDS_FOR_EACH: f64 = 0.5;
    let extent = VideoReader::open(data, options.limits, options.control.flag())?.extent()?;
    let most = options.max_pictures.max(1);
    let count = (((extent.end - extent.start) / SECONDS_FOR_EACH) as usize).clamp(FEWEST.min(most), most);
    let search = Search {
        options,
        seen: Mutex::new(Seen::Nothing),
    };
    let pictures = PictureOptions {
        accuracy: Accuracy::Exact,
        limits: options.limits,
        control: options.control.clone(),
        threads: options.threads.clone(),
        ..PictureOptions::default()
    };
    look(data, &Moments::Spread(count), &pictures, &search)?;
    let seen = search.seen.into_inner().unwrap_or_else(PoisonError::into_inner);
    Ok(seen.crop(options))
}

/// Content of a picture, from the first to behind the last column and row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Inside {
    left: usize,
    right: usize,
    top: usize,
    bottom: usize,
}

/// Smallest and largest value of every sample.
struct Extent {
    low: RgbImage,
    high: RgbImage,
}

/// All pictures so far.
enum Seen {
    Nothing,
    Inside {
        size: (u32, u32),
        inside: Option<Inside>,
    },
    Extent(Extent),
    /// They differ in size, or everything belongs to the content.
    NoBorder,
}

struct Search<'o> {
    options: &'o BorderOptions,
    seen: Mutex<Seen>,
}

impl Inside {
    /// `None` when there is only border.
    fn find(image: &RgbImage, options: &BorderOptions) -> Option<Self> {
        const CHANNELS: usize = 3;
        let (width, height) = (image.width as usize, image.height as usize);
        let is_border = |pixel: &[u8]| pixel.iter().all(|&value| value <= options.tolerance);
        let mut columns = vec![0_usize; width];
        let mut rows = Vec::with_capacity(height);
        for row in image.pixels.chunks_exact((width * CHANNELS).max(1)) {
            let mut count = 0;
            for (column, pixel) in columns.iter_mut().zip(row.as_chunks::<CHANNELS>().0) {
                let is_border = usize::from(is_border(pixel));
                *column += is_border;
                count += is_border;
            }
            rows.push(count);
        }
        let find = |counts: &[usize], whole: usize| {
            let is_content = |&count: &usize| (count as f64) < whole as f64 * f64::from(options.min_share);
            Some((
                counts.iter().position(is_content)?,
                counts.iter().rposition(is_content)? + 1,
            ))
        };
        let ((left, right), (top, bottom)) = (find(&columns, height)?, find(&rows, width)?);
        Some(Self {
            left,
            right,
            top,
            bottom,
        })
    }

    fn with(self, other: Self) -> Self {
        Self {
            left: self.left.min(other.left),
            right: self.right.max(other.right),
            top: self.top.min(other.top),
            bottom: self.bottom.max(other.bottom),
        }
    }

    /// Even borders around it; sides with too little border keep it.
    fn crop(self, (width, height): (u32, u32), least: u32) -> Option<Crop> {
        let sides = |start: usize, end: usize, whole: u32| {
            let (start, end) = (start as u32, end as u32);
            let start = if start >= least { start & !1 } else { 0 };
            let end = if whole.saturating_sub(end) >= least {
                even_up(end)
            } else {
                whole
            };
            (start, end.min(whole))
        };
        let (left, right) = sides(self.left, self.right, width);
        let (top, bottom) = sides(self.top, self.bottom, height);
        let crop = Crop {
            left,
            top,
            width: right - left,
            height: bottom - top,
        };
        ((crop.width, crop.height) != (width, height)).then_some(crop)
    }
}

impl Extent {
    fn add(&mut self, image: &RgbImage) {
        for (low, &value) in self.low.pixels.iter_mut().zip(&image.pixels) {
            *low = value.min(*low);
        }
        for (high, &value) in self.high.pixels.iter_mut().zip(&image.pixels) {
            *high = value.max(*high);
        }
    }

    fn changes(&self) -> RgbImage {
        let pairs = self.high.pixels.iter().zip(&self.low.pixels);
        RgbImage {
            pixels: pairs.map(|(high, low)| high.abs_diff(*low)).collect(),
            ..self.low.clone()
        }
    }
}

impl Seen {
    fn crop(&self, options: &BorderOptions) -> Option<Crop> {
        match self {
            Self::Nothing | Self::NoBorder => None,
            Self::Inside { size, inside } => (*inside)?.crop(*size, options.min_size),
            Self::Extent(extent) => {
                let size = (extent.low.width, extent.low.height);
                Inside::find(&extent.changes(), options)?.crop(size, options.min_size)
            }
        }
    }

    fn add_inside(&mut self, new_size: (u32, u32), new: Option<Inside>, least: u32) {
        match self {
            Self::Nothing => {
                *self = Self::Inside {
                    size: new_size,
                    inside: new,
                }
            }
            Self::Inside { size, inside } if *size == new_size => {
                *inside = match (*inside, new) {
                    (Some(one), Some(other)) => Some(one.with(other)),
                    (one, other) => one.or(other),
                };
            }
            _ => *self = Self::NoBorder,
        }
        if let Self::Inside {
            size,
            inside: Some(inside),
        } = self
            && inside.crop(*size, least).is_none()
        {
            *self = Self::NoBorder;
        }
    }

    fn add_image(&mut self, image: &RgbImage) {
        match self {
            Self::Nothing => {
                *self = Self::Extent(Extent {
                    low: image.clone(),
                    high: image.clone(),
                });
            }
            Self::Extent(extent) if (extent.low.width, extent.low.height) == (image.width, image.height) => {
                extent.add(image);
            }
            _ => *self = Self::NoBorder,
        }
    }
}

/// What is kept of a picture until it is its turn.
enum View {
    Inside((u32, u32), Option<Inside>),
    Image(RgbImage),
}

impl Viewer for Search<'_> {
    type View = View;

    fn view(&self, _track: &Track, frame: &Frame) -> View {
        let image = frame.to_rgb_buffer();
        match self.options.kind {
            BorderKind::Black => View::Inside((image.width, image.height), Inside::find(&image, self.options)),
            BorderKind::Still => View::Image(image),
        }
    }

    fn take(&self, _index: usize, _wanted: f64, shown: Option<&(f64, View)>) -> bool {
        let mut seen: MutexGuard<'_, Seen> = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        match shown {
            Some((_, View::Inside(size, inside))) => seen.add_inside(*size, *inside, self.options.min_size),
            Some((_, View::Image(image))) => seen.add_image(image),
            None => {}
        }
        !matches!(*seen, Seen::NoBorder)
    }
}

const fn even_up(value: u32) -> u32 {
    value.saturating_add(1) & !1
}

impl Crop {
    /// The same inside of a picture, on even borders, `None` when nothing of it lies there.
    pub fn within(self, width: u32, height: u32) -> Option<Self> {
        let (left, top) = (even_up(self.left), even_up(self.top));
        let right = self.left.saturating_add(self.width).min(width);
        let bottom = self.top.saturating_add(self.height).min(height);
        // the last column of an odd width may stay
        let end = |end: u32, whole: u32| if end == whole { end } else { end & !1 };
        let width = end(right, width).checked_sub(left).filter(|&width| width > 0)?;
        let height = end(bottom, height).checked_sub(top).filter(|&height| height > 0)?;
        Some(Self {
            left,
            top,
            width,
            height,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Grey noise on black, or on whatever `outside` is.
    fn image(size: (u32, u32), content: Crop, outside: u8) -> RgbImage {
        let pixel = |x: u32, y: u32| {
            let is_inside = (content.left..content.left + content.width).contains(&x)
                && (content.top..content.top + content.height).contains(&y);
            if is_inside {
                60 + ((x * 31 + y * 17) % 150) as u8
            } else {
                outside
            }
        };
        let places = (0..size.1).flat_map(|y| (0..size.0).map(move |x| (x, y)));
        RgbImage {
            width: size.0,
            height: size.1,
            pixels: places.flat_map(|(x, y)| [pixel(x, y); 3]).collect(),
        }
    }

    const fn crop(left: u32, top: u32, width: u32, height: u32) -> Crop {
        Crop {
            left,
            top,
            width,
            height,
        }
    }

    #[test]
    fn bars_of_all_pictures_count() {
        let options = BorderOptions::default();
        let size = (100, 80);
        let mut seen = Seen::Nothing;
        for content in [crop(0, 11, 100, 57), crop(0, 0, 0, 0), crop(7, 9, 60, 50)] {
            let image = image(size, content, 20);
            seen.add_inside(size, Inside::find(&image, &options), options.min_size);
        }
        assert_eq!(seen.crop(&options), Some(crop(0, 8, 100, 60)));
        seen.add_inside(size, Inside::find(&image(size, crop(0, 2, 100, 77), 0), &options), 4);
        assert!(matches!(seen, Seen::NoBorder));
    }

    #[test]
    fn only_black_is_no_border() {
        let options = BorderOptions::default();
        let mut seen = Seen::Nothing;
        seen.add_inside(
            (50, 50),
            Inside::find(&image((50, 50), crop(0, 0, 0, 0), 0), &options),
            4,
        );
        assert_eq!(seen.crop(&options), None);
    }

    #[test]
    fn what_never_changes_is_a_border() {
        let options = BorderOptions {
            kind: BorderKind::Still,
            ..BorderOptions::default()
        };
        let mut seen = Seen::Nothing;
        let content = crop(10, 0, 64, 60);
        seen.add_image(&image((90, 60), content, 200));
        assert_eq!(seen.crop(&options), None);
        let mut other = image((90, 60), content, 200);
        let is_content = |index: usize| (10..74).contains(&(index / 3 % 90));
        let changed = other
            .pixels
            .iter_mut()
            .enumerate()
            .filter(|(index, _)| is_content(*index));
        changed.for_each(|(_, value)| *value ^= 0xFF);
        seen.add_image(&other);
        assert_eq!(seen.crop(&options), Some(crop(10, 0, 64, 60)));
    }

    #[test]
    fn crops_stay_inside() {
        let crop = |left, top, width, height| Crop {
            left,
            top,
            width,
            height,
        };
        assert_eq!(crop(1, 0, 9, 9).within(100, 100), Some(crop(2, 0, 8, 8)));
        assert_eq!(crop(0, 0, 500, 500).within(101, 99), Some(crop(0, 0, 101, 99)));
        assert_eq!(crop(200, 0, 5, 5).within(101, 99), None);
        assert_eq!(crop(u32::MAX, 0, u32::MAX, 5).within(101, 99), None);
    }
}
