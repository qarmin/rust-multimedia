//! Codes and scans of coefficients that VC-1 took over from the MPEG-4 of Microsoft, so both decoders read them.

#![expect(
    clippy::indexing_slicing,
    reason = "the arrays are larger than any run or level of the tables"
)]

pub mod coefficients;
pub mod progressive;
pub mod scan;

use crate::decoders::common::blocks::bits::CodeTable;

/// Looks up the index of codes that have a one in front to mark their length.
pub fn table(codes: &[u32]) -> CodeTable<u8> {
    CodeTable::new(codes.iter().zip(0..).map(|(&marked, index)| {
        let length = marked.ilog2();
        (marked ^ (1 << length), length as u8, index)
    }))
}

/// A set of codes for coefficients with what its escapes need.
pub struct CoefficientTable {
    pub codes: CodeTable<u8>,
    pub set: &'static coefficients::CodingSet,
    /// Largest level of each run and largest run of each level, for codes that do not end the block and those that do.
    pub largest_levels: [[u8; 64]; 2],
    pub largest_runs: [[u8; 64]; 2],
}

impl CoefficientTable {
    pub fn new(set: &'static coefficients::CodingSet) -> Self {
        let mut largest_levels = [[0; 64]; 2];
        let mut largest_runs = [[0; 64]; 2];
        for (index, (&run, &level)) in set.runs.iter().zip(set.levels).enumerate() {
            let is_last = usize::from(index >= set.first_last);
            let largest_level: &mut u8 = &mut largest_levels[is_last][usize::from(run)];
            *largest_level = level.max(*largest_level);
            let largest_run: &mut u8 = &mut largest_runs[is_last][usize::from(level)];
            *largest_run = run.max(*largest_run);
        }
        Self {
            codes: table(set.codes),
            set,
            largest_levels,
            largest_runs,
        }
    }
}
