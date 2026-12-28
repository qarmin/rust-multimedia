//! Which part of the pictures a command keeps.

use vidia::{
    Control, Threads,
    pictures::{BorderKind, BorderOptions, Crop, PictureSize, find_borders},
};

fn parse_side(text: &str) -> Result<u32, String> {
    text.parse().map_err(|error| format!("{text:?}: {error}"))
}

fn parse_pair(text: &str) -> Result<(u32, u32), String> {
    let (first, second) = text.split_once('x').ok_or("a size looks like 1280x720")?;
    Ok((parse_side(first)?, parse_side(second)?))
}

/// A side that is left out may have any length.
pub(crate) fn parse_size(text: &str) -> Result<PictureSize, String> {
    let (width, height) = text.split_once('x').ok_or("a size looks like 1280x720 or 1280x")?;
    let side = |text: &str| {
        if text.is_empty() {
            Ok(u32::MAX)
        } else {
            parse_side(text)
        }
    };
    Ok(PictureSize::Within {
        width: side(width)?,
        height: side(height)?,
    })
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Cropping {
    Fixed(Crop),
    Borders(BorderKind),
}

pub(crate) fn parse_cropping(text: &str) -> Result<Cropping, String> {
    match text {
        "black" => Ok(Cropping::Borders(BorderKind::Black)),
        "still" => Ok(Cropping::Borders(BorderKind::Still)),
        _ => parse_crop(text).map(Cropping::Fixed),
    }
}

fn parse_crop(text: &str) -> Result<Crop, String> {
    let (size, place) = text.split_once('+').ok_or("a crop looks like 1920x800+0+140")?;
    let (width, height) = parse_pair(size)?;
    let (left, top) = parse_pair(&place.replacen('+', "x", 1))?;
    Ok(Crop {
        left,
        top,
        width,
        height,
    })
}

impl Cropping {
    /// `None` when there are no borders.
    pub(crate) fn find(self, data: &[u8], threads: Threads, control: &Control) -> vidia::Result<Option<Crop>> {
        let crop = match self {
            Self::Fixed(crop) => Some(crop),
            Self::Borders(kind) => find_borders(
                data,
                &BorderOptions {
                    kind,
                    control: control.clone(),
                    threads,
                    ..BorderOptions::default()
                },
            )?,
        };
        control.finish();
        Ok(crop)
    }
}

/// As [`parse_cropping`] takes it.
pub(crate) fn as_text(crop: Crop) -> String {
    format!("{}x{}+{}+{}", crop.width, crop.height, crop.left, crop.top)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_crops() {
        let size = |width, height| PictureSize::Within { width, height };
        assert_eq!(parse_size("1280x720").unwrap(), size(1280, 720));
        assert_eq!(parse_size("320x").unwrap(), size(320, u32::MAX));
        let crop = parse_crop("1920x800+4+140").unwrap();
        assert_eq!((crop.left, crop.top, crop.width, crop.height), (4, 140, 1920, 800));
        assert_eq!(as_text(crop), "1920x800+4+140");
        for wrong in ["1920", "1920x800", "1920x800+1", "ax2+1+1"] {
            parse_crop(wrong).unwrap_err();
        }
    }
}
