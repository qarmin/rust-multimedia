//! Pictures of a video that players turn in another way than the one it is compared with.

use crate::media::{Chroma, Frame, Orientation, Plane};

/// The picture as a player shows it. Chroma that no layout describes afterwards is left out.
pub(super) fn turned(frame: Frame, orientation: Orientation) -> Frame {
    if orientation.is_upright() {
        return frame;
    }
    let is_on_side = orientation.is_on_side();
    let size = (frame.width, frame.height);
    let chroma_size = frame.chroma.plane_size(frame.width, frame.height);
    let chroma = match frame.chroma {
        Chroma::Yuv422 if is_on_side => Chroma::Yuv440,
        Chroma::Yuv440 if is_on_side => Chroma::Yuv422,
        Chroma::Yuv411 if is_on_side => Chroma::Monochrome,
        chroma => chroma,
    };
    let [luma, first, second] = &frame.planes;
    let of_chroma = |plane: &Plane| match chroma {
        Chroma::Monochrome => Plane::U8(Vec::new()),
        _ => turned_plane(plane, chroma_size, orientation),
    };
    let planes = [
        turned_plane(luma, size, orientation),
        of_chroma(first),
        of_chroma(second),
    ];
    let (width, height) = orientation.size_of(size);
    Frame {
        width,
        height,
        chroma,
        pixel_aspect: frame.pixel_aspect.map(|aspect| aspect.turned(orientation)),
        planes,
        alpha: frame.alpha.as_ref().map(|alpha| turned_plane(alpha, size, orientation)),
        ..frame
    }
}

fn turned_plane(plane: &Plane, (width, height): (u32, u32), orientation: Orientation) -> Plane {
    let size = (width as usize, height as usize);
    match plane {
        Plane::U8(samples) => Plane::U8(turned_samples(samples, size, orientation)),
        Plane::U16(samples) => Plane::U16(turned_samples(samples, size, orientation)),
    }
}

fn turned_samples<T: Copy>(samples: &[T], size: (usize, usize), orientation: Orientation) -> Vec<T> {
    let (width, height) = orientation.size_of(size);
    let places = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
    let sources = places.map(|place| orientation.source_of(place, size));
    sources
        .filter_map(|(x, y)| samples.get(y * size.0 + x).copied())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{ColorInfo, Rotation};

    fn frame() -> Frame {
        Frame {
            width: 3,
            height: 2,
            chroma: Chroma::Yuv422,
            bit_depth: 8,
            color: ColorInfo::default(),
            pixel_aspect: None,
            pts: Some(7),
            damaged: false,
            lost_blocks: None,
            planes: [vec![1, 2, 3, 4, 5, 6], vec![1, 2, 3, 4], vec![5, 6, 7, 8]].map(Plane::U8),
            alpha: None,
        }
    }

    #[test]
    fn samples_are_turned_clockwise() {
        let quarter = turned(frame(), Orientation::turned(Rotation::Clockwise90));
        assert_eq!((quarter.width, quarter.height), (2, 3));
        assert_eq!((quarter.chroma, quarter.pts), (Chroma::Yuv440, Some(7)));
        assert_eq!(quarter.to_bytes(), [4, 1, 5, 2, 6, 3, 3, 1, 4, 2, 7, 5, 8, 6]);
        let half = turned(frame(), Orientation::turned(Rotation::Half));
        assert_eq!(half.to_bytes(), [6, 5, 4, 3, 2, 1, 4, 3, 2, 1, 8, 7, 6, 5]);
    }

    #[test]
    fn four_quarters_change_nothing() {
        let twice = turned(
            turned(frame(), Orientation::turned(Rotation::Clockwise90)),
            Orientation::turned(Rotation::Clockwise90),
        );
        assert_eq!(twice, turned(frame(), Orientation::turned(Rotation::Half)));
        let back = turned(
            turned(frame(), Orientation::turned(Rotation::Clockwise90)),
            Orientation::turned(Rotation::Clockwise270),
        );
        assert_eq!(back, frame());
    }
}
