//! Colour spaces of JP2 files that are not RGB: YCbCr, inks and `CIELab`.

use super::jp2::Jp2;
use crate::{
    icc::lab::{D50, LabToSrgb},
    prelude::*,
};

pub(super) const ENUMCS_SYCC: u32 = 18;
pub(super) const ENUMCS_YCCK: u32 = 13;
pub(super) const ENUMCS_CMYK: u32 = 12;
pub(super) const ENUMCS_CIELAB: u32 = 14;
/// YCbCr of e-sRGB; `OpenJPEG` converts it with the same matrix within rounding.
pub(super) const ENUMCS_ES_YCC: u32 = 24;

/// Inks are subtractive: `r = (1 - c) * (1 - k)`, the conversion `OpenJPEG`'s `opj_decompress` applies to CMYK files.
pub(super) fn cmyk_to_rgb(planes: &[Vec<u16>], max: i32) -> Vec<Vec<u16>> {
    let k = &planes[3];
    (0..3)
        .map(|ink| {
            let inks = planes[ink].iter().zip(k);
            inks.map(|(&c, &k)| ((max - i32::from(c)) * (max - i32::from(k)) / max) as u16)
                .collect()
        })
        .collect()
}

/// YCbCr of the first three channels to inks (the sYCC conversion inverted), K kept.
pub(super) fn ycck_to_cmyk(planes: &[Vec<u16>], precision: u32, max: i32) -> Vec<Vec<u16>> {
    let mut cmyk = sycc_to_rgb(&planes[..3], precision, max);
    for plane in &mut cmyk {
        for v in plane.iter_mut() {
            *v = (max - i32::from(*v)) as u16;
        }
    }
    cmyk.push(planes[3].clone());
    cmyk
}

/// Full-range YCbCr (JFIF matrix) to RGB with the truncation of `OpenJPEG`'s `sycc_to_rgb`.
fn sycc_to_rgb(planes: &[Vec<u16>], precision: u32, max: i32) -> Vec<Vec<u16>> {
    let offset = 1i32 << (precision - 1);
    let mut out: Vec<Vec<u16>> = (0..3).map(|_| Vec::with_capacity(planes[0].len())).collect();
    for ((&y, &cb), &cr) in planes[0].iter().zip(&planes[1]).zip(&planes[2]) {
        let (y, cb, cr) = (i32::from(y), i32::from(cb) - offset, i32::from(cr) - offset);
        let r = y + (1.402 * cr as f32) as i32;
        let g = y - (0.344 * cb as f32 + 0.714 * cr as f32) as i32;
        let b = y + (1.772 * cb as f32) as i32;
        for (plane, v) in out.iter_mut().zip([r, g, b]) {
            plane.push(v.clamp(0, max) as u16);
        }
    }
    out
}

/// The first three channels as RGB when `colourspace` stores something else in them.
pub(super) fn to_rgb(colourspace: u32, planes: &[Vec<u16>], precision: u32, jp2: &Jp2) -> Option<Vec<Vec<u16>>> {
    let first = planes.get(..3)?;
    let max = (1i32 << precision) - 1;
    match colourspace {
        ENUMCS_SYCC | ENUMCS_ES_YCC => Some(sycc_to_rgb(first, precision, max)),
        ENUMCS_CIELAB => Some(lab_to_rgb(
            first,
            jp2.lab.unwrap_or_else(|| LabRange::standard(precision)),
            max,
        )),
        _ => None,
    }
}

/// How the codes of a `CIELab` picture map to L*, a* and b* (T.801 M.11.7.4): the range of every channel and the code of its zero.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct LabRange {
    pub range: [u32; 3],
    pub offset: [u32; 3],
    pub illuminant: u32,
}

impl LabRange {
    pub(super) const D50: u32 = 0x0044_3530;
    pub(super) const D65: u32 = 0x0044_3635;

    fn standard(precision: u32) -> Self {
        let half = 1 << (precision - 1);
        Self {
            range: [100, 170, 200],
            offset: [0, half, half / 4 * 3],
            illuminant: Self::D50,
        }
    }
}

fn lab_to_rgb(planes: &[Vec<u16>], lab: LabRange, max: i32) -> Vec<Vec<u16>> {
    const WHITE_D65: [f64; 3] = [0.950_47, 1.0, 1.088_83];
    let converter = LabToSrgb::new(if lab.illuminant == LabRange::D65 {
        WHITE_D65
    } else {
        D50
    });
    let max = f64::from(max);
    let value = |channel: usize, code: u16| {
        (f64::from(code) - f64::from(lab.offset[channel])) * f64::from(lab.range[channel]) / max
    };
    let mut out: Vec<Vec<u16>> = (0..3).map(|_| Vec::with_capacity(planes[0].len())).collect();
    for ((&l, &a), &b) in planes[0].iter().zip(&planes[1]).zip(&planes[2]) {
        let rgb = converter.convert([value(0, l), value(1, a), value(2, b)]);
        for (plane, v) in out.iter_mut().zip(rgb) {
            plane.push((v * max + 0.5) as u16);
        }
    }
    out
}
