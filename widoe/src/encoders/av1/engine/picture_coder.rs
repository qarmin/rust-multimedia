//! A picture from the decisions on it to its bits.

use std::sync::Arc;

use super::{
    block::Task,
    cdef_search::{self, CdefChoice},
    cdf::CdfContext,
    lf::LfLevels,
    lf_search,
    picture::Planes,
    pixel::Pixel,
    range::RangeEncoder,
    wave::{Decided, Wave},
};

/// One of so many lines of samples across the edges of blocks tells enough about the strength of the deblocking filter.
const LINE_DISTANCE: usize = 4;

/// What was decided on a picture is filtered and written.
pub struct Input<'a, S> {
    pub wave: &'a Wave<S>,
    pub task: &'a Task<'a, S>,
    /// Visible size in samples.
    pub width: usize,
    pub height: usize,
    pub quantizer: u8,
    pub probabilities: &'a CdfContext,
    pub threads: usize,
}

pub struct Output<S> {
    pub tile: Vec<u8>,
    pub recon: Planes<S>,
    pub probabilities: Arc<CdfContext>,
    pub deblocking: LfLevels,
    pub cdef: CdefChoice,
}

pub fn finish<S: Pixel>(input: &Input<S>) -> Output<S> {
    let Decided {
        records,
        mut recon,
        grid,
    } = input.wave.decided();
    let task = input.task;
    let distance = if task.effort.samples_filters { LINE_DISTANCE } else { 1 };
    let deblocking = lf_search::choose_and_apply(
        &mut recon,
        task.source,
        &grid,
        (input.width, input.height),
        (distance, input.threads),
    );
    let cdef = cdef_search::choose_and_apply(
        &mut recon,
        task.source,
        &grid,
        input.quantizer,
        task.lambda,
        (&task.effort, input.threads),
    );
    let mut probabilities = input.probabilities.clone();
    let mut coder = RangeEncoder::new();
    for (record, &number) in records.iter().zip(&cdef.numbers) {
        record.write(&mut coder, &mut probabilities, (number.into(), cdef.bits));
    }
    probabilities.reset_counters(task.rules.is_key);
    Output {
        tile: coder.finish(),
        recon,
        probabilities: Arc::new(probabilities),
        deblocking,
        cdef,
    }
}
