//! The context model of FFV1: the quantised differences of the neighbours of a sample choose the adaptive state its residual is coded with.

use crate::encoders::ffv1::range::{CONTEXT_SIZE, INITIAL_STATE, RangeEncoder};

pub const INPUTS: usize = 5;
const TABLE_SIZE: usize = 128;
const FULL_SIZE: usize = 256;

/// Quantisation of a difference, as the run lengths of the levels from zero upwards, for the differences 0 to 127.
type Runs = &'static [u32];

const FINE: Runs = &[1, 1, 3, 8, 51, 64];
const FLAT: Runs = &[TABLE_SIZE as u32];
/// Learned quickly.
const FEW_CONTEXTS: [Runs; INPUTS] = [FINE, FINE, FINE, FLAT, FLAT];
/// Needs some pictures to learn, and is better from then on. Found by trying changes on six clips. ffmpeg takes no set of tables with more than
/// 32768 combinations of levels.
const MANY_CONTEXTS: [Runs; INPUTS] = [
    &[1, 1, 2, 8, 116],
    &[1, 2, 9, 46, 70],
    &[1, 1, 4, 122],
    &[1, 2, 125],
    &[1, 2, 125],
];
/// Pictures from one key picture to the next that make up for the learning; the measured sizes cross at 3.
const LONG_ENOUGH: u32 = 3;

const fn levels(runs: Runs) -> usize {
    2 * runs.len() - 1
}

/// How the contexts follow from the neighbours, RFC 9043, sections 3.4 and 3.5.
pub struct Model {
    runs: [Runs; INPUTS],
    tables: [[i32; FULL_SIZE]; INPUTS],
    contexts: usize,
}

fn table(runs: Runs, scale: usize) -> [i32; FULL_SIZE] {
    let mut table = [0; FULL_SIZE];
    let levels = runs.iter().enumerate();
    let half = levels.flat_map(|(level, &run)| (0..run).map(move |_| (level * scale) as i32));
    for (entry, value) in table.iter_mut().zip(half) {
        *entry = value;
    }
    for i in 1..TABLE_SIZE {
        table[FULL_SIZE - i] = -table[i];
    }
    table[TABLE_SIZE] = -table[TABLE_SIZE - 1];
    table
}

impl Model {
    pub fn new(keyframe_interval: u32) -> Self {
        let runs = if keyframe_interval < LONG_ENOUGH {
            FEW_CONTEXTS
        } else {
            MANY_CONTEXTS
        };
        let mut scale = 1;
        let tables = runs.map(|input| {
            let table = table(input, scale);
            scale *= levels(input);
            table
        });
        Self {
            runs,
            tables,
            contexts: scale.div_ceil(2),
        }
    }

    /// The states of one kind of plane that has seen nothing.
    pub fn states(&self) -> Vec<[u8; CONTEXT_SIZE]> {
        vec![[INITIAL_STATE; CONTEXT_SIZE]; self.contexts]
    }

    /// Positive or negative; the sign says that the residual is to be negated.
    #[inline]
    pub fn context(&self, differences: [i32; INPUTS]) -> i32 {
        let level = |input: usize| self.tables[input][usize::from(differences[input] as u8)];
        level(0) + level(1) + level(2) + level(3) + level(4)
    }

    /// The tables as the parameters carry them, RFC 9043, section 4.1.
    pub fn write(&self, coder: &mut RangeEncoder<'_>) {
        for runs in self.runs {
            let mut state = [INITIAL_STATE; CONTEXT_SIZE];
            for &run in runs {
                coder.put_symbol(&mut state, run as i32 - 1, false);
            }
        }
    }
}
