use super::*;

const WIDTH: usize = 72;
const HEIGHT: usize = 56;

/// A picture that moves by some samples, with noise.
fn picture(shift: usize, noise: i32, seed: u32) -> [Vec<u8>; 3] {
    let mut state = seed;
    let mut plane = |width: usize, height: usize, shift: f32, scale: f32| {
        let places = (0..height).flat_map(|y| (0..width).map(move |x| (x, y)));
        let samples = places.map(|(x, y)| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let added = (state >> 16) as i32 % (2 * noise + 1) - noise;
            let (x, y) = ((x as f32 + shift) * scale, y as f32 * scale);
            let value = 128.0 + 60.0 * (x * 0.13).sin() * (y * 0.17).cos() + 20.0 * (x * 0.41 + y * 0.3).sin();
            (value as i32 + added).clamp(0, 255) as u8
        });
        samples.collect::<Vec<u8>>()
    };
    let shift = shift as f32;
    [
        plane(WIDTH, HEIGHT, shift, 1.0),
        plane(WIDTH / 2, HEIGHT / 2, shift / 2.0, 2.0),
        plane(WIDTH / 2, HEIGHT / 2, shift / 2.0, 2.0),
    ]
}

fn views(planes: &[Vec<u8>; 3]) -> [View<'_, u8>; 3] {
    [0, 1, 2].map(|index| {
        let shift = usize::from(index > 0);
        View {
            samples: &planes[index],
            stride: WIDTH >> shift,
            width: WIDTH >> shift,
            height: HEIGHT >> shift,
        }
    })
}

fn error(a: &[Vec<u8>; 3], b: &[Vec<u8>; 3]) -> u32 {
    let samples = a.iter().flatten().zip(b.iter().flatten());
    samples.map(|(&a, &b)| u32::from(a.abs_diff(b)).pow(2)).sum()
}

fn filtered(source: &[Vec<u8>; 3], around: &[(i32, [Vec<u8>; 3])], threads: usize) -> [Vec<u8>; 3] {
    let neighbours: Vec<_> = around
        .iter()
        .map(|(distance, planes)| Neighbour {
            planes: views(planes),
            distance: *distance,
        })
        .collect();
    steadied(views(source), &neighbours, 12.0, threads)
}

#[test]
fn noise_goes_and_the_moving_picture_stays() {
    let clean = picture(8, 0, 1);
    let noisy = picture(8, 6, 1);
    let around =
        [(-1, 5), (1, 11), (-2, 2), (2, 14)].map(|(distance, shift)| (distance, picture(shift, 6, 100 + shift as u32)));
    let steady = filtered(&noisy, &around, 1);
    assert_eq!(steady.each_ref().map(Vec::len), noisy.each_ref().map(Vec::len));
    let (after, before) = (error(&steady, &clean), error(&noisy, &clean));
    assert!(after * 3 < before * 2, "{after} of {before}");
    assert_eq!(filtered(&noisy, &around, 5), steady, "threads change nothing");
}

#[test]
fn pictures_that_show_something_else_do_not_count() {
    let source = picture(0, 2, 1);
    let other = source
        .each_ref()
        .map(|plane| plane.iter().map(|&sample| 255 - sample).collect());
    let steady = filtered(&source, &[(1, other)], 1);
    // where the picture is as bright as its negative both may look the same
    let changed = steady[0].iter().zip(&source[0]).filter(|(a, b)| a != b).count();
    assert!(changed * 10 < source[0].len(), "{changed}");
}

#[test]
fn equal_pictures_stay_as_they_are() {
    let source = picture(3, 4, 7);
    assert_eq!(
        filtered(&source, &[(-1, source.clone()), (1, source.clone())], 1),
        source
    );
}
