//! Decoding of a whole picture once all of its slices are there.

use std::sync::{Arc, Condvar, Mutex, PoisonError};

use crate::decoders::{
    common::{Shade, arithmetic_writer::Cut, interrupt},
    hevc::{
        fault::Fault,
        format::Format,
        layout::Layout,
        picture::{BlockState, ListEntry, Output, Reference, Work},
        picture_filter::PictureFilter,
        picture_set::PictureSet,
        scratch::Scratch,
        sequence::Sequence,
        slice_decoder::{Carried, SliceContext, SliceDecoder},
        slice_header::SliceHeader,
        unit::PartEnd,
    },
};

/// The one fault of a picture whose slices are right but too few.
pub const LACKS_BLOCKS: &str = "HEVC picture without all of its blocks";

/// A slice, for all of its segments.
pub struct Slice<F: Format> {
    pub header: SliceHeader,
    /// Raster address of its first tree block.
    pub address: usize,
    pub lists: [Vec<ListEntry<F>>; 2],
}

pub struct SliceSegment<F: Format> {
    pub slice: Arc<Slice<F>>,
    pub is_dependent: bool,
    /// Raster address of its first tree block.
    pub address: usize,
    pub payload: Vec<u8>,
    /// Where the blocks begin in the payload.
    pub data: usize,
    pub part_ends: Vec<PartEnd>,
    /// Place of the unit in the file.
    pub offset: u64,
    /// See [`SliceContext::shade`].
    pub shade: Option<Shade>,
}

/// Where a segment that was only checked can be cut off.
#[derive(Clone)]
pub struct Trace {
    /// Of the segment in the file.
    pub offset: u64,
    /// By the number of the block that follows.
    pub cuts: Vec<(u32, Cut)>,
    /// See [`Work::states`].
    pub states: Vec<BlockState>,
    pub is_whole: bool,
}

/// What went wrong with a picture, and whether it is decoded at all yet.
#[derive(Default)]
pub struct Report {
    state: Mutex<Option<Option<(Fault, u64)>>>,
    changed: Condvar,
    traces: Mutex<Vec<Trace>>,
}

impl Report {
    /// Waits for the end of the picture and tells its first error.
    pub fn wait(&self) -> Option<(Fault, u64)> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(result) = *state {
                return result;
            }
            state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Of the segments, once the picture is done.
    pub fn take_traces(&self) -> Vec<Trace> {
        std::mem::take(&mut self.traces.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn add_trace(&self, trace: Trace) {
        self.traces.lock().unwrap_or_else(PoisonError::into_inner).push(trace);
    }

    /// Of a picture that is not decoded here.
    pub fn of_nothing(fault: Option<(Fault, u64)>) -> Self {
        let report = Self::default();
        report.set(fault);
        report
    }

    fn set(&self, result: Option<(Fault, u64)>) {
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = Some(result);
        self.changed.notify_all();
    }
}

/// Memory of a thread that decodes pictures.
pub struct Workspace<F: Format> {
    pub work: Work<F>,
    pub scratch: Scratch<F>,
}

impl<F: Format> Workspace<F> {
    pub fn new(sequence: &Sequence, has_samples: bool) -> Self {
        Self {
            work: Work::new(sequence, has_samples),
            scratch: Scratch::new(),
        }
    }
}

pub struct PictureJob<F: Format> {
    pub sequence: Arc<Sequence>,
    pub set: Arc<PictureSet>,
    pub layout: Arc<Layout>,
    /// Picture order count.
    pub order: i32,
    pub segments: Vec<SliceSegment<F>>,
    pub output: Output<F>,
    /// Shows through where blocks are lost.
    pub substitute: Option<Arc<Reference<F>>>,
    /// See [`Work::has_samples`].
    pub has_samples: bool,
    /// See [`Work::smooths_edges`].
    pub smooths_edges: bool,
    /// See [`crate::decoders::hevc::output::Stage::most_rows`].
    pub most_rows: usize,
    /// Found before the blocks were looked at.
    pub fault: Option<(Fault, u64)>,
}

impl<F: Format> PictureJob<F> {
    pub fn run(self, workspace: &mut Workspace<F>, report: &Report) {
        /// Nobody waits forever when a picture ends with a panic.
        struct Guard<'a>(&'a Report, Option<(Fault, u64)>);

        impl Drop for Guard<'_> {
            fn drop(&mut self) {
                self.0.set(self.1);
            }
        }

        let mut guard = Guard(report, Some((Fault::Invalid("HEVC picture"), 0)));
        guard.1 = self.decode(workspace, report);
    }

    /// Tells the first error.
    fn decode(self, Workspace { work, scratch }: &mut Workspace<F>, report: &Report) -> Option<(Fault, u64)> {
        let (sequence, set, layout) = (&*self.sequence, &*self.set, &*self.layout);
        work.reset();
        work.has_samples = self.has_samples;
        work.smooths_edges = self.smooths_edges;
        // what a picture takes from itself has to be decoded already, which only the vectors tell
        let mut headers = self.segments.iter().map(|segment| &segment.slice.header);
        let refers_to_itself = sequence.screen.refers_to_itself || headers.any(|header| header.refers_to_itself);
        work.has_motion = self.has_samples || refers_to_itself;
        let mut carried = Carried::default();
        let mut fault = self.fault;
        let extension = match set.extension(sequence) {
            Ok(extension) => extension,
            Err(error) => return Some((error, 0)),
        };
        let needs_unfiltered = extension.has_two_versions(set, sequence);
        let mut filter = PictureFilter::new(self.output, layout, needs_unfiltered);
        for segment in &self.segments {
            if interrupt::requested() {
                return Some((Fault::Invalid(interrupt::STOPPED), segment.offset));
            }
            let slice = &*segment.slice;
            let context = SliceContext {
                sequence,
                set,
                extension,
                layout,
                header: &slice.header,
                address: slice.address,
                most_rows: self.most_rows,
                order: self.order,
                lists: slice.lists.each_ref().map(Vec::as_slice),
                shade: segment.shade,
            };
            let result = SliceDecoder::decode(
                context,
                (&segment.payload, segment.data, &segment.part_ends),
                (segment.address, segment.is_dependent),
                &mut carried,
                (&mut *work, &mut *scratch),
                &mut filter,
            );
            if !self.has_samples {
                report.add_trace(Trace {
                    offset: segment.offset,
                    cuts: std::mem::take(&mut work.cuts),
                    states: std::mem::take(&mut work.states),
                    is_whole: result.is_ok(),
                });
            }
            if let Err(error) = result {
                fault.get_or_insert((error, segment.offset));
            }
        }
        // to hide the rest of the picture takes long
        if interrupt::requested() {
            return Some((Fault::Invalid(interrupt::STOPPED), 0));
        }
        let has_lost = filter.finish(work, (sequence, set, layout), self.substitute.as_deref());
        if has_lost {
            let offset = self.segments.last().map_or(0, |segment| segment.offset);
            fault.get_or_insert((Fault::Invalid(LACKS_BLOCKS), offset));
        }
        fault
    }
}
