//! A frame of a parsed dataset ready to show: decoded, a palette expanded or a gray frame windowed to 8 bits, with
//! the Modality LUT, VOI LUT and palette read from the dataset. [`display_frame`] does all of it; the parts are public
//! so that a viewer can decode once and change the window with [`window::to_8bit`](crate::dicom::window::to_8bit).

use alloc::borrow::Cow;

use dicom_core::{PrimitiveValue, Tag};
use dicom_dictionary_std::tags::{
    BLUE_PALETTE_COLOR_LOOKUP_TABLE_DATA, BLUE_PALETTE_COLOR_LOOKUP_TABLE_DESCRIPTOR,
    GREEN_PALETTE_COLOR_LOOKUP_TABLE_DATA, GREEN_PALETTE_COLOR_LOOKUP_TABLE_DESCRIPTOR, LUT_DATA, LUT_DESCRIPTOR,
    MODALITY_LUT_SEQUENCE, PIXEL_DATA, PIXEL_REPRESENTATION, PLANAR_CONFIGURATION, RED_PALETTE_COLOR_LOOKUP_TABLE_DATA,
    RED_PALETTE_COLOR_LOOKUP_TABLE_DESCRIPTOR, RESCALE_INTERCEPT, RESCALE_SLOPE,
    SEGMENTED_BLUE_PALETTE_COLOR_LOOKUP_TABLE_DATA, SEGMENTED_GREEN_PALETTE_COLOR_LOOKUP_TABLE_DATA,
    SEGMENTED_RED_PALETTE_COLOR_LOOKUP_TABLE_DATA, VOILUT_FUNCTION, VOILUT_SEQUENCE, WINDOW_CENTER, WINDOW_WIDTH,
};
use dicom_encoding::adapters::PixelDataObject;
use dicom_object::{DefaultDicomObject, InMemDicomObject};

use super::shape;
use crate::{
    ColorType, Error, Image, Result,
    dicom::{
        FrameShape, Photometric, TransferSyntax, decode_frame,
        palette::{Palette, expand_segments},
        window::{Display, Lut, Modality, Rescale, Voi, VoiFunction, Window, to_8bit},
    },
};

const SIGNED_PIXEL_REPRESENTATION: i32 = 1;
const PLANAR_BY_PLANE: i32 = 1;

fn integer(obj: &InMemDicomObject, tag: Tag) -> Option<i32> {
    obj.get(tag)?.value().to_int::<i32>().ok()
}

/// A multi-valued DS or numeric element; a decimal string comes back joined with backslashes by `to_str`.
fn numbers(obj: &InMemDicomObject, tag: Tag) -> Vec<f64> {
    let Some(element) = obj.get(tag) else {
        return Vec::new();
    };
    if let Ok(text) = element.value().to_str() {
        return text.split('\\').filter_map(|v| v.trim().parse().ok()).collect();
    }
    element.value().to_multi_float64().unwrap_or_default()
}

fn number(obj: &InMemDicomObject, tag: Tag) -> Option<f64> {
    numbers(obj, tag).first().copied()
}

struct LutDescriptor {
    entries: usize,
    first: i32,
    bits: u8,
}

fn lut_descriptor(obj: &InMemDicomObject, tag: Tag) -> Option<LutDescriptor> {
    let values = obj.get(tag)?.value().to_multi_int::<i32>().ok()?;
    let &[entries, first, bits] = values.as_slice() else {
        return None;
    };
    Some(LutDescriptor {
        entries: Palette::entries(entries as u16),
        first,
        bits: u8::try_from(bits).ok()?,
    })
}

fn words(obj: &InMemDicomObject, tag: Tag) -> Option<Vec<u16>> {
    let data = obj.get(tag)?.value().to_multi_int::<u16>().ok()?;
    (!data.is_empty()).then_some(data)
}

/// Values of 8 bits are stored two to a word, the first one in the low byte (PS3.3 C.7.6.3.1.6).
fn unpacked(words: &[u16]) -> impl Iterator<Item = u16> {
    words.iter().flat_map(|word| word.to_le_bytes().map(u16::from))
}

fn lut_from(obj: &InMemDicomObject, descriptor: Tag, data: Tag) -> Option<Lut> {
    let LutDescriptor { entries, first, bits } = lut_descriptor(obj, descriptor)?;
    let data = words(obj, data)?;
    let packed = bits <= 8 && entries > 1 && data.len() == entries.div_ceil(2);
    Some(Lut {
        first,
        bits,
        data: if packed {
            unpacked(&data).take(entries).collect()
        } else {
            data
        },
    })
}

/// One colour of the palette, from its table or else from its segments.
fn palette_lut(obj: &InMemDicomObject, descriptor: Tag, data: Tag, segments: Tag) -> Result<Lut> {
    if let Some(lut) = lut_from(obj, descriptor, data) {
        return Ok(lut);
    }
    let missing = || Error::corrupt("dicom", "PALETTE COLOR without its lookup tables");
    let LutDescriptor { entries, first, bits } = lut_descriptor(obj, descriptor).ok_or_else(missing)?;
    let segments = words(obj, segments).ok_or_else(missing)?;
    let data = if bits <= 8 {
        expand_segments(&unpacked(&segments).collect::<Vec<_>>(), false, entries)?
    } else {
        expand_segments(&segments, true, entries)?
    };
    Ok(Lut { first, bits, data })
}

fn sequence_lut(obj: &InMemDicomObject, sequence: Tag) -> Option<Lut> {
    let item = obj.get(sequence)?.value().items()?.first()?;
    lut_from(item, LUT_DESCRIPTOR, LUT_DATA)
}

/// Every Window Center and Width pair (0028,1050) and (0028,1051), with the VOI LUT Function (0028,1056).
/// Pairs with a width below 1 are left out.
pub fn windows(obj: &DefaultDicomObject) -> Vec<Window> {
    let function = obj
        .get(VOILUT_FUNCTION)
        .and_then(|e| e.value().to_str().ok())
        .and_then(|f| VoiFunction::from_dicom(f.trim()))
        .unwrap_or_default();
    numbers(obj, WINDOW_CENTER)
        .into_iter()
        .zip(numbers(obj, WINDOW_WIDTH))
        .filter(|&(_, width)| width >= 1.0)
        .map(|(center, width)| Window {
            center,
            width,
            function,
        })
        .collect()
}

/// The palette of a PALETTE COLOR dataset, stored as tables or as segments.
pub fn palette(obj: &DefaultDicomObject) -> Result<Palette> {
    Ok(Palette {
        red: palette_lut(
            obj,
            RED_PALETTE_COLOR_LOOKUP_TABLE_DESCRIPTOR,
            RED_PALETTE_COLOR_LOOKUP_TABLE_DATA,
            SEGMENTED_RED_PALETTE_COLOR_LOOKUP_TABLE_DATA,
        )?,
        green: palette_lut(
            obj,
            GREEN_PALETTE_COLOR_LOOKUP_TABLE_DESCRIPTOR,
            GREEN_PALETTE_COLOR_LOOKUP_TABLE_DATA,
            SEGMENTED_GREEN_PALETTE_COLOR_LOOKUP_TABLE_DATA,
        )?,
        blue: palette_lut(
            obj,
            BLUE_PALETTE_COLOR_LOOKUP_TABLE_DESCRIPTOR,
            BLUE_PALETTE_COLOR_LOOKUP_TABLE_DATA,
            SEGMENTED_BLUE_PALETTE_COLOR_LOOKUP_TABLE_DATA,
        )?,
    })
}

/// Pixel Representation, the Modality LUT (a sequence, else Rescale Slope and Intercept) and the VOI LUT (the first
/// window, else the first VOI LUT sequence item, else the frame's own range) of the dataset.
pub fn display_settings(obj: &DefaultDicomObject) -> Result<Display> {
    let modality = sequence_lut(obj, MODALITY_LUT_SEQUENCE).map_or_else(
        || {
            Modality::Rescale(Rescale {
                slope: number(obj, RESCALE_SLOPE).unwrap_or(1.0),
                intercept: number(obj, RESCALE_INTERCEPT).unwrap_or(0.0),
            })
        },
        Modality::Lut,
    );
    let voi = match windows(obj).first() {
        Some(&window) => Voi::Window(window),
        None => sequence_lut(obj, VOILUT_SEQUENCE).map_or(Voi::Auto, Voi::Lut),
    };
    Ok(Display {
        signed: integer(obj, PIXEL_REPRESENTATION) == Some(SIGNED_PIXEL_REPRESENTATION),
        modality,
        voi,
        photometric: frame_shape(obj)?.photometric,
    })
}

fn frame_shape(obj: &DefaultDicomObject) -> Result<FrameShape> {
    let mut frame = shape(obj).map_err(|name| Error::corrupt("dicom", format!("missing or unsupported {name}")))?;
    frame.planar = integer(obj, PLANAR_CONFIGURATION) == Some(PLANAR_BY_PLANE);
    Ok(frame)
}

fn pixels_are_bytes(obj: &DefaultDicomObject) -> bool {
    obj.get(PIXEL_DATA)
        .is_some_and(|e| matches!(e.value().primitive(), Some(PrimitiveValue::U8(_))))
}

/// Frames of single bits follow each other without padding: `data` starts at the byte that holds the first pixel of
/// frame `index`, the result has that pixel in its lowest bit.
fn align_bits<'a>(data: Cow<'a, [u8]>, index: u32, shape: &FrameShape) -> Cow<'a, [u8]> {
    let pixels = u64::from(shape.width) * u64::from(shape.height);
    let shift = u64::from(index) % 8 * (pixels % 8) % 8;
    if shift == 0 {
        return data;
    }
    let following = data.iter().skip(1).copied().chain([0]);
    let mut aligned: Vec<u8> = data
        .iter()
        .zip(following)
        .map(|(&low, high)| (u16::from_le_bytes([low, high]) >> shift) as u8)
        .collect();
    aligned.truncate(pixels.div_ceil(8) as usize);
    Cow::Owned(aligned)
}

/// Frame `index` as the codecs return it: stored values, unsigned, Planar Configuration 1 interleaved, no
/// windowing and no palette.
pub fn decode_object_frame(obj: &DefaultDicomObject, index: u32) -> Result<Image> {
    let uid = obj.transfer_syntax_uid();
    let ts = TransferSyntax::from_uid(uid).ok_or_else(|| Error::unsupported("dicom", uid))?;
    // words are already in host order in the parsed dataset, only a value kept as bytes is still as in the file
    let ts = if ts == TransferSyntax::ExplicitVrBigEndian && !pixels_are_bytes(obj) {
        TransferSyntax::ExplicitVrLittleEndian
    } else {
        ts
    };
    let data = obj
        .frame_pixel_data(index)
        .ok_or_else(|| Error::InvalidArgument(format!("no frame {index}")))?;
    let shape = frame_shape(obj)?;
    let data = if obj.bits_allocated() == Some(1) {
        align_bits(data, index, &shape)
    } else {
        data
    };
    crate::error::guard("dicom", || decode_frame(ts, &data, shape))
}

/// Frame `index` for display with the dataset's own settings ([`display_settings`]).
pub fn display_frame(obj: &DefaultDicomObject, index: u32) -> Result<Image> {
    display_frame_with(obj, index, &display_settings(obj)?)
}

/// Frame `index` for display with `display` instead of the dataset's window: a PALETTE COLOR frame is expanded through
/// the dataset's palette, a gray frame windowed to 8 bits (one of up to 8 unsigned bits without a window and MONOCHROME1 stays as stored), colour returned as is.
pub fn display_frame_with(obj: &DefaultDicomObject, index: u32, display: &Display) -> Result<Image> {
    let image = decode_object_frame(obj, index)?;
    if image.color() != ColorType::Gray {
        return Ok(image);
    }
    if display.photometric == Photometric::PaletteColor {
        return palette(obj)?.apply(&image);
    }
    let shown_as_stored = image.bits() <= 8
        && !display.signed
        && display.voi == Voi::Auto
        && display.photometric != Photometric::Monochrome1;
    if shown_as_stored {
        Ok(image)
    } else {
        to_8bit(&image, display)
    }
}
