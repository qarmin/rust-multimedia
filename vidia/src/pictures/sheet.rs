//! Pictures of a video side by side in one.

use imagia::{ColorType, Image};

use super::{Moments, Picture, PictureOptions, PictureSize, collect};
use crate::error::{Error, Result};

#[derive(Debug, Clone)]
pub struct SheetOptions {
    pub columns: usize,
    pub rows: usize,
    /// Of the whole sheet, 1920x1080 at most unless said otherwise.
    pub size: PictureSize,
    /// Accuracy, limits, control and threads; the size comes from that of the sheet.
    pub pictures: PictureOptions,
}

impl Default for SheetOptions {
    fn default() -> Self {
        const SIDE: usize = 3;
        Self {
            columns: SIDE,
            rows: SIDE,
            size: PictureSize::Within {
                width: 1920,
                height: 1080,
            },
            pictures: PictureOptions::default(),
        }
    }
}

/// Pictures spread evenly over the video in rows from the top left to the bottom right. The ones that are lost stay
/// black.
pub fn contact_sheet(data: &[u8], options: &SheetOptions) -> Result<Image> {
    let (columns, rows) = (options.columns.max(1), options.rows.max(1));
    let share = |whole: u32, count: usize| whole / u32::try_from(count).unwrap_or(u32::MAX);
    let (width, height) = options.size.bounds();
    let pictures = PictureOptions {
        size: PictureSize::Within {
            width: share(width, columns).max(1),
            height: share(height, rows).max(1),
        },
        ..options.pictures.clone()
    };
    let count = columns.saturating_mul(rows);
    let limit = u64::from(width) * u64::from(height);
    if count as u64 > limit {
        return Err(Error::LimitExceeded {
            what: "number of pictures on a sheet",
            limit,
        });
    }
    let taken = collect(data, &Moments::Spread(count), &pictures)?;
    let images = taken.iter().filter_map(|picture| picture.image.as_ref().ok());
    let (width, height) = images.fold((0, 0), |(width, height), image| {
        (width.max(image.width() as usize), height.max(image.height() as usize))
    });
    if width == 0 {
        // all of them failed for the same reason
        let first = taken.into_iter().find_map(|picture| picture.image.err());
        return Err(first.unwrap_or(Error::UnknownFormat));
    }
    assemble(&taken, (columns, rows), (width, height))
}

fn assemble(taken: &[Picture], (columns, rows): (usize, usize), (width, height): (usize, usize)) -> Result<Image> {
    const CHANNELS: usize = 3;
    let stride = columns * width * CHANNELS;
    let mut pixels = vec![0; stride * rows * height];
    for picture in taken {
        let Ok(image) = &picture.image else { continue };
        let (column, row) = (picture.index % columns, picture.index / columns);
        let Some(samples) = image.as_u8() else { continue };
        let (image_width, image_height) = (image.width() as usize, image.height() as usize);
        let line_length = image_width * CHANNELS;
        // a smaller one, after a change of the size in the video, is in the middle of its place
        let left = column * width + (width - image_width) / 2;
        let above = row * height + (height - image_height) / 2;
        let lines = pixels.chunks_exact_mut(stride).skip(above);
        for (line, source) in lines.zip(samples.chunks_exact(line_length)) {
            if let Some(line) = line.get_mut(left * CHANNELS..) {
                line.iter_mut().zip(source).for_each(|(to, from)| *to = *from);
            }
        }
    }
    Ok(Image::from_u8(
        (columns * width) as u32,
        (rows * height) as u32,
        ColorType::Rgb,
        pixels,
    )?)
}
