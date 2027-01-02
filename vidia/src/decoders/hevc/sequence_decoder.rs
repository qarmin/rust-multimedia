//! Pictures of one coded video sequence, which share their size and format.

use std::sync::{Arc, Mutex, PoisonError};

use crate::decoders::{
    common::Shade,
    hevc::{
        fault::{Fault, Outcome},
        format::{Deep, Extended, Format, Narrow},
        layout::Layout,
        output::Stage,
        picture::{ListEntry, Output, Reference},
        picture_buffer::{Candidate, KnownPicture, NewPicture, PictureBuffer, References},
        picture_decoder::{PictureJob, Report, Slice, SliceSegment, Workspace},
        picture_set::PictureSet,
        planner::{Planned, PlannedSegment, PlannedSlice, RawSegment},
        sequence::Sequence,
        slice_header::SliceHeader,
        unit::PartEnd,
    },
};

/// Samples of up to this depth fit into 16 bits through all steps of a prediction.
const DEEPEST_FOR_SHORT_LEVELS: u32 = 12;

/// What is known about a picture before its first slice.
pub struct PictureStart {
    /// Picture order count.
    pub order: i32,
    /// Nothing before it matters any more.
    pub is_restart: bool,
    /// Pictures that were not shown yet never will be.
    pub drops_earlier: bool,
    pub is_shown: bool,
    pub pts: Option<i64>,
    /// Nobody needs its samples.
    pub is_left_out: bool,
}

/// A slice segment without the parts of its header that all slices of a picture share.
pub struct SegmentData {
    /// `None` when it goes on with the slice before it.
    pub header: Option<SliceHeader>,
    pub address: usize,
    pub payload: Vec<u8>,
    pub data: usize,
    pub part_ends: Vec<PartEnd>,
    pub offset: u64,
    /// Its skipped units are filled.
    pub shade: Option<Shade>,
    /// For hardware, `None` when the segment is decoded here.
    pub raw: Option<RawSegment>,
}

/// Hides the type of the samples.
pub trait SequenceDecoder: Send {
    fn start_picture(
        &mut self,
        start: &PictureStart,
        set: &Arc<PictureSet>,
        header: &SliceHeader,
        stage: &mut Stage,
    ) -> Outcome<()>;
    fn add_segment(&mut self, segment: SegmentData) -> Outcome<()>;
    /// Starts the decoding of the picture.
    fn finish_picture(&mut self, stage: &mut Stage);
    /// Shows all that is left.
    fn finish(&mut self, stage: &mut Stage);
    /// Numbers of the pictures that later ones may refer to.
    fn references(&self) -> Vec<u64>;
    fn candidates(&self) -> Vec<KnownPicture>;
    /// Numbers of the pictures that are not done with, as later ones may refer to them or they wait to be shown.
    fn held(&self) -> Vec<u64>;
}

pub fn new(sequence: &Arc<Sequence>) -> Box<dyn SequenceDecoder> {
    let deepest = sequence.depths[0].max(sequence.depths[1]);
    if sequence.range.extended_precision || deepest > DEEPEST_FOR_SHORT_LEVELS {
        Box::new(Pictures::<Extended>::new(sequence))
    } else if deepest > 8 {
        Box::new(Pictures::<Deep>::new(sequence))
    } else {
        Box::new(Pictures::<Narrow>::new(sequence))
    }
}

/// A picture whose slices are being collected.
struct Current<F: Format> {
    order: i32,
    set: Arc<PictureSet>,
    layout: Arc<Layout>,
    references: References<F>,
    segments: Vec<SliceSegment<F>>,
    /// The same for hardware.
    planned: Vec<PlannedSegment>,
    output: Output<F>,
    picture: Arc<Reference<F>>,
    is_shown: bool,
    pts: Option<i64>,
    is_left_out: bool,
    /// Numbers of the pictures that it is predicted from.
    sources: Vec<u64>,
    fault: Option<(Fault, u64)>,
}

struct Pictures<F: Format> {
    sequence: Arc<Sequence>,
    buffer: PictureBuffer<F>,
    current: Option<Current<F>>,
    /// Of the parameter set that was used last.
    layout: Option<(Arc<PictureSet>, Arc<Layout>)>,
    workspaces: Arc<Mutex<Vec<Workspace<F>>>>,
}

impl<F: Format> Pictures<F> {
    fn new(sequence: &Arc<Sequence>) -> Self {
        Self {
            sequence: Arc::clone(sequence),
            buffer: PictureBuffer::new(Arc::clone(sequence)),
            current: None,
            layout: None,
            workspaces: Arc::default(),
        }
    }

    fn layout(&mut self, set: &Arc<PictureSet>) -> Outcome<Arc<Layout>> {
        if let Some((known, layout)) = &self.layout
            && Arc::ptr_eq(known, set)
        {
            return Ok(Arc::clone(layout));
        }
        let (columns, rows) = (self.sequence.columns() as usize, self.sequence.rows() as usize);
        let layout = Arc::new(Layout::new(columns, rows, set.tiles.as_ref())?);
        self.layout = Some((Arc::clone(set), Arc::clone(&layout)));
        Ok(layout)
    }
}

impl<F: Format> SequenceDecoder for Pictures<F> {
    fn start_picture(
        &mut self,
        start: &PictureStart,
        set: &Arc<PictureSet>,
        header: &SliceHeader,
        stage: &mut Stage,
    ) -> Outcome<()> {
        let layout = self.layout(set)?;
        if start.is_restart {
            if start.drops_earlier {
                self.buffer.discard();
            } else {
                self.buffer.clear(|picture| stage.show(picture));
            }
        }
        self.buffer.has_samples = !stage.only_checks;
        let mut references = self.buffer.find_references(header, start.order, start.is_left_out);
        let has_two_versions = set.extension(&self.sequence)?.has_two_versions(set, &self.sequence);
        self.buffer.make_room(has_two_versions, |picture| stage.show(picture));
        let (output, picture) = self.buffer.allocate(start.order);
        references.current = header
            .refers_to_itself
            .then(|| Candidate::current(Arc::clone(&picture)));
        self.current = Some(Current {
            order: start.order,
            set: Arc::clone(set),
            layout,
            references,
            segments: Vec::new(),
            planned: Vec::new(),
            output,
            picture,
            is_shown: start.is_shown,
            pts: start.pts,
            is_left_out: start.is_left_out,
            sources: Vec::new(),
            fault: None,
        });
        Ok(())
    }

    fn add_segment(&mut self, segment: SegmentData) -> Outcome<()> {
        const NOT_STARTED: Fault = Fault::Invalid("HEVC slice segment without the one before");
        let current = self.current.as_mut().ok_or(NOT_STARTED)?;
        let is_dependent = segment.header.is_none();
        if let Some(raw) = segment.raw {
            let slice = match &segment.header {
                None => Arc::clone(&current.planned.last().ok_or(NOT_STARTED)?.slice),
                Some(header) => Arc::new(PlannedSlice {
                    lists: [0, 1].map(|list| {
                        let candidates = current.references.list(list, header).into_iter();
                        candidates.map(Candidate::stored_frame).collect()
                    }),
                    header: header.clone(),
                }),
            };
            current.planned.push(PlannedSegment {
                slice,
                is_dependent,
                address: segment.address,
                data: segment.data,
                raw,
            });
        }
        let slice = match segment.header {
            None => Arc::clone(&current.segments.last().ok_or(NOT_STARTED)?.slice),
            Some(header) => {
                let lists = [0, 1].map(|list| current.references.list(list, &header));
                if lists.iter().flatten().any(|candidate| candidate.is_missing) {
                    let fault = Fault::Invalid("HEVC picture without one of its references");
                    current.fault.get_or_insert((fault, segment.offset));
                }
                let sources = lists.iter().flatten().filter_map(|candidate| candidate.number);
                current.sources.extend(sources);
                let entries = |list: Vec<&Candidate<F>>| -> Vec<ListEntry<F>> {
                    list.into_iter().map(Candidate::entry).collect()
                };
                Arc::new(Slice {
                    lists: lists.map(entries),
                    header,
                    address: segment.address,
                })
            }
        };
        current.segments.push(SliceSegment {
            slice,
            is_dependent,
            address: segment.address,
            payload: segment.payload,
            data: segment.data,
            part_ends: segment.part_ends,
            offset: segment.offset,
            shade: segment.shade,
        });
        Ok(())
    }

    fn finish_picture(&mut self, stage: &mut Stage) {
        let Some(current) = self.current.take() else {
            return;
        };
        stage.add_links((stage.next_number(), current.sources));
        if current.is_left_out {
            let report = Arc::new(Report::of_nothing(None));
            let new = NewPicture {
                picture: current.picture,
                report: Arc::clone(&report),
                number: stage.next_number(),
                is_shown: current.is_shown,
                pts: current.pts,
                is_left_out: true,
            };
            stage.run(Box::new(|| {}), report);
            self.buffer.insert(new, |picture| stage.show(picture));
            return;
        }
        if stage.is_planning() {
            let report = Arc::new(Report::of_nothing(current.fault));
            let new = NewPicture {
                picture: current.picture,
                report: Arc::clone(&report),
                number: stage.next_number(),
                is_shown: current.is_shown,
                pts: current.pts,
                is_left_out: false,
            };
            let frames = |candidates: &[Candidate<F>]| candidates.iter().filter_map(Candidate::stored_frame).collect();
            stage.plan(Planned {
                surface: new.number as u32,
                order: current.order,
                sequence: Arc::clone(&self.sequence),
                set: current.set,
                layout: current.layout,
                before: frames(&current.references.before),
                after: frames(&current.references.after),
                long_term: frames(&current.references.long_term),
                stored: self.buffer.stored_frames(),
                segments: current.planned,
            });
            stage.run(Box::new(|| {}), report);
            self.buffer.insert(new, |picture| stage.show(picture));
            return;
        }
        let report = Arc::new(Report::default());
        let job = PictureJob {
            sequence: Arc::clone(&self.sequence),
            set: current.set,
            layout: current.layout,
            order: current.order,
            segments: current.segments,
            output: current.output,
            substitute: self.buffer.substitute(current.order),
            has_samples: !stage.only_checks,
            smooths_edges: !stage.leaves_edges,
            most_rows: stage.most_rows,
            fault: current.fault,
        };
        let new = NewPicture {
            picture: current.picture,
            report: Arc::clone(&report),
            number: stage.next_number(),
            is_shown: current.is_shown,
            pts: current.pts,
            is_left_out: false,
        };
        let (workspaces, own_report) = (Arc::clone(&self.workspaces), Arc::clone(&report));
        let decode = move || {
            let pop = || workspaces.lock().unwrap_or_else(PoisonError::into_inner).pop();
            let workspace = pop().filter(|workspace| workspace.work.fits(job.has_samples));
            let mut workspace = workspace.unwrap_or_else(|| Workspace::new(&job.sequence, job.has_samples));
            job.run(&mut workspace, &own_report);
            workspaces
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(workspace);
        };
        stage.run(Box::new(decode), report);
        self.buffer.insert(new, |picture| stage.show(picture));
    }

    fn finish(&mut self, stage: &mut Stage) {
        self.finish_picture(stage);
        self.buffer.clear(|picture| stage.show(picture));
    }

    fn references(&self) -> Vec<u64> {
        self.buffer.references().collect()
    }

    fn candidates(&self) -> Vec<KnownPicture> {
        self.buffer.candidates()
    }

    fn held(&self) -> Vec<u64> {
        self.buffer.held()
    }
}

impl<F: Format> References<F> {
    /// The list of references of a slice, clause 8.3.4.
    fn list(&self, list: usize, header: &SliceHeader) -> Vec<&Candidate<F>> {
        let (first, second) = if list == 0 {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        let all = first.iter().chain(second).chain(&self.long_term).chain(&self.current);
        let all: Vec<_> = all.collect();
        if all.is_empty() {
            return Vec::new();
        }
        (0..header.active[list])
            .map(|index| all[header.place(list, index, all.len())])
            .collect()
    }
}
