//! Pictures on their way out of the decoder: the order of finished ones, and their conversion.

use std::{collections::VecDeque, sync::Arc};

use crate::decoders::{
    common::{
        accelerated::{self, FrameShape},
        interrupt,
        media::{Chroma, ColorInfo, Frame, PixelAspect, Plane},
    },
    hevc::{
        fault::Fault,
        format::{Format, Sample},
        picture::{PlaneSize, Reference},
        picture_decoder::{Report, Trace},
        planner::Planned,
        pool::{Job, Pool},
        sequence::Sequence,
    },
};

/// A picture that is to be shown, maybe not decoded yet.
pub trait Shown: Send {
    fn number(&self) -> u64;
    /// Only for a finished picture.
    fn frame(&self) -> Frame;
    /// The same for hardware that has the samples.
    fn on_surface(&self) -> accelerated::ShownPicture;
}

pub struct ShownPicture<F: Format> {
    pub number: u64,
    pub picture: Arc<Reference<F>>,
    pub sequence: Arc<Sequence>,
    pub report: Arc<Report>,
    pub pts: Option<i64>,
}

impl<F: Format> Shown for ShownPicture<F> {
    fn number(&self) -> u64 {
        self.number
    }

    fn frame(&self) -> Frame {
        let sequence = &*self.sequence;
        let (width, height) = sequence.shown_size();
        let bit_depth = sequence.depths[0].max(sequence.depths[1]);
        let sizes = PlaneSize::all(sequence);
        let plane = |index: usize| -> Plane {
            let (size, rows) = (sizes[index], &self.picture.planes[index]);
            if size.width == 0 {
                return F::Sample::plane(Vec::new(), bit_depth);
            }
            let (left, top) = (sequence.window.left >> size.across, sequence.window.top >> size.down);
            let (width, height) = (width >> size.across, height >> size.down);
            // it was only checked
            if rows.count() == 0 {
                return F::Sample::plane(vec![F::Sample::default(); (width * height) as usize], bit_depth);
            }
            let (left, width) = (left as usize, width as usize);
            let samples = rows.read(top as usize..(top + height) as usize);
            let shift = bit_depth - sequence.depths[usize::from(index > 0)];
            let mut result = Vec::with_capacity(width * height as usize);
            if shift == 0 && width == rows.stride() {
                // one long copy does without the memory behind the target being read first
                result.extend_from_slice(samples);
                return F::Sample::plane(result, bit_depth);
            }
            for row in samples.chunks(rows.stride()) {
                let row = &row[left..left + width];
                if shift == 0 {
                    result.extend_from_slice(row);
                } else {
                    result.extend(row.iter().map(|sample| F::Sample::new(sample.get() << shift)));
                }
            }
            F::Sample::plane(result, bit_depth)
        };
        Frame {
            width,
            height,
            chroma: chroma_of(sequence),
            bit_depth: bit_depth as u8,
            color: ColorInfo::from_h273(sequence.vui.is_full_range, sequence.vui.color_codes),
            pixel_aspect: PixelAspect::from_vui(sequence.vui.aspect),
            pts: self.pts,
            damaged: self.report.wait().is_some(),
            lost_blocks: None,
            planes: [plane(0), plane(1), plane(2)],
            alpha: None,
        }
    }

    fn on_surface(&self) -> accelerated::ShownPicture {
        let sequence = &*self.sequence;
        let (width, height) = sequence.shown_size();
        accelerated::ShownPicture {
            surface: self.number as u32,
            shape: FrameShape {
                left: sequence.window.left,
                top: sequence.window.top,
                width,
                height,
                chroma: chroma_of(sequence),
                bit_depth: sequence.depths[0].max(sequence.depths[1]) as u8,
                color: ColorInfo::from_h273(sequence.vui.is_full_range, sequence.vui.color_codes),
                pixel_aspect: PixelAspect::from_vui(sequence.vui.aspect),
            },
            pts: self.pts,
            damaged: self.report.wait().is_some(),
            only: None,
        }
    }
}

pub const fn chroma_of(sequence: &Sequence) -> Chroma {
    match sequence.chroma_format {
        0 => Chroma::Monochrome,
        2 => Chroma::Yuv422,
        3 => Chroma::Yuv444,
        _ => Chroma::Yuv420,
    }
}

/// Runs the decoding of pictures and hands out the results in an order that does not depend on the threads.
pub struct Stage {
    /// Nobody asks for samples.
    pub only_checks: bool,
    /// The edges of blocks are to be seen as they are.
    pub leaves_edges: bool,
    /// Rows of tree blocks behind which a slice is not read any more.
    pub most_rows: usize,
    pool: Pool,
    /// Pictures in decoding.
    running: VecDeque<Arc<Report>>,
    /// Number of the first picture that nobody has waited for.
    first_running: u64,
    shown: VecDeque<Box<dyn Shown>>,
    faults: Vec<(Fault, u64)>,
    /// References of the pictures since these were asked for the last time.
    links: Vec<PictureLinks>,
    /// Pictures that something else decodes, `None` when they are decoded here.
    planned: Option<Vec<Planned>>,
    /// Of the picture that was finished last.
    traces: Vec<Trace>,
}

/// Numbers of a picture and of those that it was predicted from.
pub type PictureLinks = (u64, Vec<u64>);

impl Stage {
    pub fn new(threads: usize) -> Self {
        Self {
            only_checks: false,
            leaves_edges: false,
            most_rows: usize::MAX,
            pool: Pool::new(threads),
            running: VecDeque::new(),
            first_running: 0,
            shown: VecDeque::new(),
            faults: Vec::new(),
            links: Vec::new(),
            planned: None,
            traces: Vec::new(),
        }
    }

    pub fn set_threads(&mut self, threads: usize) {
        self.finish();
        self.pool = Pool::new(threads);
    }

    /// Number of the next picture.
    pub fn next_number(&self) -> u64 {
        self.first_running + self.running.len() as u64
    }

    pub fn run(&mut self, job: Job, report: Arc<Report>) {
        // threads of the pool do not know by themselves when nobody wants the picture any more
        let cancel = interrupt::current();
        self.pool.run(Box::new(move || interrupt::watching(&cancel, job)));
        self.running.push_back(report);
        while self.running.len() > self.pool.threads() {
            self.finish_first();
        }
    }

    fn finish_first(&mut self) {
        if let Some(report) = self.running.pop_front() {
            self.faults.extend(report.wait());
            self.first_running += 1;
            self.traces = report.take_traces();
        }
    }

    /// Waits for everything that was started.
    pub fn finish(&mut self) {
        while !self.running.is_empty() {
            self.finish_first();
        }
    }

    pub fn show(&mut self, picture: Box<dyn Shown>) {
        self.shown.push_back(picture);
    }

    /// The next picture to show, unless it might still be in decoding.
    pub fn next_frame(&mut self) -> Option<Frame> {
        self.next_shown().map(|picture| picture.frame())
    }

    /// Like [`next_frame`](Self::next_frame) without copying the picture.
    pub fn skip_frame(&mut self) -> bool {
        self.next_shown().is_some()
    }

    fn next_shown(&mut self) -> Option<Box<dyn Shown>> {
        let first_running = self.first_running;
        self.shown.pop_front_if(|picture| picture.number() < first_running)
    }

    /// From now on pictures are only collected for [`take_planned`](Self::take_planned).
    pub fn plan_only(&mut self) {
        self.planned = Some(Vec::new());
    }

    pub const fn is_planning(&self) -> bool {
        self.planned.is_some()
    }

    pub fn plan(&mut self, picture: Planned) {
        self.planned.get_or_insert_default().push(picture);
    }

    pub fn take_planned(&mut self) -> Vec<Planned> {
        self.planned.as_mut().map(std::mem::take).unwrap_or_default()
    }

    /// The next picture to show that was planned.
    pub fn next_on_surface(&mut self) -> Option<accelerated::ShownPicture> {
        self.finish();
        self.next_shown().map(|picture| picture.on_surface())
    }

    pub fn add_links(&mut self, links: PictureLinks) {
        self.links.push(links);
    }

    pub fn take_links(&mut self) -> Vec<PictureLinks> {
        std::mem::take(&mut self.links)
    }

    pub fn traces(&self) -> &[Trace] {
        &self.traces
    }

    pub fn take_faults(&mut self) -> Vec<(Fault, u64)> {
        std::mem::take(&mut self.faults)
    }
}
