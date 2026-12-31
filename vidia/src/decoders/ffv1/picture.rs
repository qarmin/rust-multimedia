//! The samples of a picture and the part of them that a slice covers.

use super::{parameters::Parameters, slice::Place};
use crate::decoders::common::media::{Chroma, ColorInfo, Frame, Matrix, Plane};

/// The part of a plane that belongs to a slice.
#[derive(Clone, Copy, Debug)]
pub(super) struct Area {
    pub(super) x: usize,
    pub(super) y: usize,
    pub(super) width: usize,
    pub(super) height: usize,
    /// Luma, chroma or transparency.
    pub(super) kind: usize,
    pub(super) is_extra: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Picture {
    pub(super) size: (u32, u32),
    chroma: Chroma,
    bits: u32,
    is_rgb: bool,
    planes: [Plane; 3],
    /// Transparency.
    extra: Option<Plane>,
}

impl Picture {
    pub(super) fn new(size: (u32, u32), parameters: &Parameters) -> Self {
        let chroma = parameters.chroma.plane_size(size.0, size.1);
        let blank = |(width, height): (u32, u32)| {
            let count = width as usize * height as usize;
            if parameters.bits > 8 {
                Plane::U16(vec![0; count])
            } else {
                Plane::U8(vec![0; count])
            }
        };
        Self {
            size,
            chroma: parameters.chroma,
            bits: parameters.bits,
            is_rgb: parameters.is_rgb,
            planes: [size, chroma, chroma].map(blank),
            extra: parameters.has_extra_plane.then(|| blank(size)),
        }
    }

    pub(super) fn fits(&self, size: (u32, u32), parameters: &Parameters) -> bool {
        self.size == size
            && self.chroma == parameters.chroma
            && self.bits == parameters.bits
            && self.is_rgb == parameters.is_rgb
            && self.extra.is_some() == parameters.has_extra_plane
    }

    /// The planes of a slice in the order in which they are coded.
    pub(super) fn areas(&self, place: Place, parameters: &Parameters) -> Vec<Area> {
        let edge = |at: u32, size: u32, count: u32| (u64::from(at) * u64::from(size) / u64::from(count)) as usize;
        let (columns, rows) = parameters.raster;
        let x = edge(place.x, self.size.0, columns);
        let y = edge(place.y, self.size.1, rows);
        let luma = Area {
            x,
            y,
            width: edge(place.x + place.width, self.size.0, columns) - x,
            height: edge(place.y + place.height, self.size.1, rows) - y,
            kind: 0,
            is_extra: false,
        };
        let (across, down) = self.chroma.steps();
        let (across, down) = (across as usize, down as usize);
        let chroma = Area {
            x: luma.x / across,
            y: luma.y / down,
            width: luma.width.div_ceil(across),
            height: luma.height.div_ceil(down),
            kind: 1,
            is_extra: false,
        };
        let mut areas = vec![luma];
        if self.chroma != Chroma::Monochrome {
            areas.extend([chroma; 2]);
        }
        if parameters.has_extra_plane {
            areas.push(Area {
                kind: 2,
                is_extra: true,
                ..luma
            });
        }
        areas
    }

    /// Takes over what a slice has decoded.
    pub(super) fn place(&mut self, samples: &SliceSamples) {
        let chroma_width = self.chroma.plane_size(self.size.0, self.size.1).0;
        let widths = [self.size.0, chroma_width, chroma_width];
        let mut colors = self.planes.iter_mut().zip(widths);
        let mut extra = self.extra.iter_mut().zip([self.size.0]);
        for part in &samples.planes {
            let target = if part.area.is_extra {
                extra.next()
            } else {
                colors.next()
            };
            let Some((plane, width)) = target else { continue };
            match (plane, &part.samples) {
                (Plane::U8(plane), Plane::U8(samples)) => part.copy_to(samples, plane, width as usize),
                (Plane::U16(plane), Plane::U16(samples)) => part.copy_to(samples, plane, width as usize),
                _ => {}
            }
        }
    }

    pub(super) fn to_frame(&self, pts: Option<i64>, damaged: bool) -> Frame {
        Frame {
            width: self.size.0,
            height: self.size.1,
            chroma: self.chroma,
            bit_depth: self.bits as u8,
            color: ColorInfo::of_matrix(
                self.is_rgb,
                if self.is_rgb {
                    Matrix::Identity
                } else {
                    Matrix::Unspecified
                },
            ),
            pixel_aspect: None,
            pts,
            damaged,
            lost_blocks: None,
            planes: self.planes.clone(),
            alpha: self.extra.clone(),
        }
    }
}

/// The rows of a plane that a slice has decoded so far.
struct Part {
    area: Area,
    samples: Plane,
}

impl Part {
    fn copy_to<S: Copy>(&self, samples: &[S], plane: &mut [S], width: usize) {
        // the chroma of slices with odd sizes can stand out by one sample
        let count = self.area.width.min(width.saturating_sub(self.area.x));
        let rows = plane.chunks_exact_mut(width.max(1)).skip(self.area.y);
        for (row, samples) in rows.zip(samples.chunks_exact(self.area.width.max(1))) {
            row[self.area.x..][..count].copy_from_slice(&samples[..count]);
        }
    }
}

/// The samples of a slice, which are put into the picture when it is done.
pub(super) struct SliceSamples {
    planes: Vec<Part>,
    bits: u32,
}

impl SliceSamples {
    pub(super) fn new(areas: &[Area], bits: u32) -> Self {
        let parts = areas.iter().map(|&area| {
            let count = area.width * area.height;
            Part {
                area,
                samples: if bits > 8 {
                    Plane::U16(Vec::with_capacity(count))
                } else {
                    Plane::U8(Vec::with_capacity(count))
                },
            }
        });
        Self {
            planes: parts.collect(),
            bits,
        }
    }

    /// Adds a row.
    pub(super) fn write(&mut self, plane: usize, samples: &[i32]) {
        match &mut self.planes[plane].samples {
            Plane::U8(plane) => plane.extend(samples.iter().map(|&sample| sample as u8)),
            Plane::U16(plane) => plane.extend(samples.iter().map(|&sample| sample as u16)),
        }
    }

    /// Undoes the transform of JPEG 2000 and adds a row to the planes in the order green, blue, red.
    pub(super) fn write_rgb(&mut self, rows: [&[i32]; 3], parameters: &Parameters) {
        let offset = 1 << self.bits;
        let mask = offset - 1;
        // RFC 9043, section 3.7.2.1
        let is_swapped = (9..=15).contains(&self.bits) && !parameters.has_extra_plane;
        let mut planes = [(); 3].map(|()| Vec::with_capacity(rows[0].len()));
        for ((&luma, &blue), &red) in rows[0].iter().zip(rows[1]).zip(rows[2]) {
            let (blue, red) = (blue - offset, red - offset);
            let base = luma - ((blue + red) >> 2);
            let mut colors = [base, base + blue, base + red];
            if is_swapped {
                colors.swap(0, 1);
            }
            for (plane, color) in planes.iter_mut().zip(colors) {
                plane.push(color & mask);
            }
        }
        for (index, samples) in planes.iter().enumerate() {
            self.write(index, samples);
        }
    }
}
