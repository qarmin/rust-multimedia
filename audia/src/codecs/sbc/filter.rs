//! The filter that puts the bands together, as the flow diagram of the specification has it.

use core::f64::consts::PI;

use super::header::MOST_BANDS;
#[cfg(not(feature = "std"))]
use crate::float::Float as _;
use crate::lazy::LazyLock;

/// Blocks that the filter remembers.
const MEMORY: usize = 10;
const MOST_TAPS: usize = MEMORY * MOST_BANDS;

/// The first half of the filter for four bands, the other one mirrors it.
const FOUR_BANDS: [f64; 21] = [
    0.0,
    0.000536548976,
    0.00149188357,
    0.00273370904,
    0.00383720193,
    0.00389205149,
    0.00186581691,
    -0.00306012286,
    0.010913762,
    0.0204385087,
    0.0288757392,
    0.032193929,
    0.0258767811,
    0.00613245186,
    -0.0288217274,
    -0.0776463494,
    0.135593274,
    0.194987841,
    0.246636662,
    0.281828203,
    0.294315332,
];
const EIGHT_BANDS: [f64; 41] = [
    0.0,
    0.000156575398,
    0.000343256425,
    0.000554620202,
    0.000823919506,
    0.00113992507,
    0.00147640169,
    0.00178371725,
    0.00201182542,
    0.00210371989,
    0.00199454554,
    0.00161656283,
    0.000902154502,
    -0.000178805361,
    -0.00164973098,
    -0.00349717454,
    0.00565949473,
    0.00802941163,
    0.0104584443,
    0.0127472335,
    0.0146525263,
    0.0159045603,
    0.0162208471,
    0.0153184106,
    0.0129371806,
    0.0088575754,
    0.00292408442,
    -0.00491578024,
    -0.0146404076,
    -0.0261098752,
    -0.0390751381,
    -0.0531873032,
    0.0679989431,
    0.0829847578,
    0.0975753918,
    0.111196689,
    0.123264548,
    0.133264415,
    0.140753505,
    0.145389847,
    0.146955068,
];

/// What only depends on the number of bands.
struct Shape {
    /// `cosines[band][place]`
    cosines: [[f32; 2 * MOST_BANDS]; MOST_BANDS],
    window: [f32; MOST_TAPS],
}

impl Shape {
    fn new(half: &[f64], bands: usize) -> Self {
        let turn = |band: usize, place: usize| (2 * band + 1) as f64 * (2 * place + bands) as f64;
        // Samples of 16 bits become values up to 1.
        let scale = -(bands as f64) / 32768.0;
        let tap = |place: usize| {
            let mirrored = MEMORY * bands - place;
            let is_turned = place > mirrored && place.is_multiple_of(2 * bands);
            let value = (half.get(place.min(mirrored)).copied().unwrap_or(0.0) * scale) as f32;
            if is_turned { -value } else { value }
        };
        Self {
            cosines: core::array::from_fn(|band| {
                core::array::from_fn(|place| (turn(band, place) * PI / (4 * bands) as f64).cos() as f32)
            }),
            window: core::array::from_fn(|place| if place < MEMORY * bands { tap(place) } else { 0.0 }),
        }
    }
}

static SHAPE_OF_FOUR: LazyLock<Shape> = LazyLock::new(|| Shape::new(&FOUR_BANDS, 4));
static SHAPE_OF_EIGHT: LazyLock<Shape> = LazyLock::new(|| Shape::new(&EIGHT_BANDS, MOST_BANDS));

/// The memory of one channel.
#[derive(Debug, Clone, Default)]
pub(super) struct Synthesis {
    blocks: [[f32; 2 * MOST_BANDS]; MEMORY],
    /// The latest block, those behind it are older and older.
    latest: usize,
}

impl Synthesis {
    /// Turns one value of each band into as many samples; `out` tells their number.
    pub(super) fn run(&mut self, values: &[f32; MOST_BANDS], out: &mut [f32]) {
        let bands = out.len();
        let shape = if bands == MOST_BANDS {
            &SHAPE_OF_EIGHT
        } else {
            &SHAPE_OF_FOUR
        };
        self.latest = self.latest.checked_sub(1).unwrap_or(MEMORY - 1);
        if let Some(block) = self.blocks.get_mut(self.latest) {
            *block = [0.0; 2 * MOST_BANDS];
            for (value, cosines) in values.iter().take(bands).zip(&shape.cosines) {
                for (sum, cos) in block.iter_mut().zip(cosines) {
                    *sum += value * cos;
                }
            }
        }
        out.fill(0.0);
        let (newer, older) = self.blocks.split_at(self.latest);
        let blocks = older.iter().chain(newer);
        for (age, (block, window)) in blocks.zip(shape.window.chunks_exact(bands)).enumerate() {
            // The older one of two neighbours gives its second half.
            let start = if age % 2 == 0 { 0 } else { bands };
            for ((out, value), tap) in out.iter_mut().zip(block.iter().skip(start)).zip(window) {
                *out += value * tap;
            }
        }
    }
}
