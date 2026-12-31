//! From NAL units to frames: which slices make a picture, what it refers to and when it is shown.

use std::sync::Arc;

use crate::decoders::{
    common::{Shade, StandIn, media::Frame},
    h264::{
        bits::{Fields, unescape},
        decoding::{CodedPicture, CodedSlice, LocatedFault, Partition, Partitions, Rules},
        fault::{Fault, Result},
        order::{OrderCounter, Orders, Place},
        output::{Output, Shown},
        parameters::{
            ParameterSets,
            sequence::{OrderCount, Sequence},
        },
        picture::FrameBuffer,
        references::{
            Finished, Numbers, References, Stored,
            lists::{Listed, Request},
        },
        refresh::Refresh,
        slice_header::{Markings, Parity, SliceHeader},
        stand_in::stand_in,
        units::{UnitType, unit_type},
        workers::Workers,
    },
};

type Buffer = Arc<FrameBuffer>;

/// The picture whose slices come in.
struct Current {
    /// Of its first slice.
    header: SliceHeader,
    coded: CodedPicture,
    is_second_field: bool,
    pts: Option<i64>,
}

/// A first field that waits for the second one.
struct Half {
    buffer: Buffer,
    header: SliceHeader,
    orders: Orders,
    pts: Option<i64>,
}

/// A picture that hardware decodes instead of the threads here.
pub(crate) struct Planned {
    pub(crate) coded: CodedPicture,
    pub(crate) is_second_field: bool,
    /// The references as they are while the picture is decoded.
    pub(crate) stored: Vec<Stored<Buffer>>,
}

/// Whether what a picture refers to has to be there.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Start {
    /// The stream begins somewhere between two key pictures.
    #[default]
    Unknown,
    /// Reference frames that were decoded since the first picture that needs no others.
    AfterIntra {
        frames: u32,
    },
    Proper,
}

#[derive(Default)]
pub(crate) struct Decoder {
    sets: ParameterSets,
    sequence: Option<Arc<Sequence>>,
    counter: OrderCounter,
    references: References<Buffer>,
    /// `PrevRefFrameNum`, `None` before the first picture.
    previous: Option<u32>,
    current: Option<Current>,
    half: Option<Half>,
    output: Output,
    workers: Workers,
    last_buffer: u32,
    start: Start,
    refresh: Refresh,
    /// Order count of the picture that the stream begins with when it is an intra picture.
    first_order: Option<i32>,
    rules: Rules,
    /// Nobody needs the samples of the pictures that come now.
    leaves_out: bool,
    /// Macroblocks that the last picture has, where only the first fault is of interest.
    last_decoded: u32,
    /// References of the pictures since these were asked for the last time.
    links: Vec<PictureLinks>,
    /// Pictures that wait for hardware, `None` when they are decoded here.
    planned: Option<Vec<Planned>>,
    /// Which of the slices that come now are filled.
    shaded: Option<(Shade, Vec<usize>)>,
    /// Slices since that was set.
    slices: usize,
}

/// The number of the buffer of a picture, and those of the ones that it was predicted from.
pub(crate) type PictureLinks = (u64, Vec<u64>);

impl Decoder {
    pub(crate) fn with_rules(rules: Rules) -> Self {
        Self {
            rules,
            start: if rules.needs_references {
                Start::Proper
            } else {
                Start::Unknown
            },
            ..Self::default()
        }
    }

    /// How many macroblocks of the last picture could be read.
    pub(crate) const fn macroblocks_before_fault(&self) -> u32 {
        self.last_decoded
    }

    /// Whether the stream keeps other pictures than its parameters allow.
    pub(crate) const fn has_contradiction(&self) -> bool {
        self.references.contradictions() > 0
    }

    pub(crate) fn follow_x264(&mut self, is_old: bool) {
        self.rules.follows_x264 = true;
        self.rules.follows_old_encoder = is_old;
    }

    pub(crate) const fn follows_x264(&self) -> bool {
        self.rules.follows_x264
    }

    pub(crate) const fn leave_out_samples(&mut self) {
        self.rules.has_no_samples = true;
    }

    pub(crate) fn set_threads(&mut self, count: usize) {
        self.workers.set_count(count);
    }

    /// From now on pictures are only followed, but neither decoded nor shown.
    pub(crate) const fn leave_out(&mut self, is_unneeded: bool) {
        self.leaves_out = is_unneeded;
    }

    /// See [`VideoDecoder::shade_next`](crate::decoders::common::VideoDecoder::shade_next).
    pub(crate) fn shade(&mut self, shaded: Option<(Shade, Vec<usize>)>) {
        self.shaded = shaded;
        self.slices = 0;
    }

    /// See [`VideoDecoder::shade_unknown`](crate::decoders::common::VideoDecoder::shade_unknown).
    pub(crate) const fn shade_unknown(&mut self, shade: Shade) {
        self.rules.unknown = Some(shade);
    }

    /// See [`VideoDecoder::stand_in`](crate::decoders::common::VideoDecoder::stand_in).
    pub(crate) fn stand_in<'a>(&mut self, units: impl Iterator<Item = &'a [u8]>) -> Option<(Vec<Vec<u8>>, StandIn)> {
        stand_in(&mut self.sets, units, self.rules)
    }

    /// From now on pictures are handed out by [`take_planned`](Self::take_planned) instead of being decoded.
    pub(crate) fn plan_only(&mut self) {
        self.planned = Some(Vec::new());
    }

    pub(crate) fn take_planned(&mut self) -> Vec<Planned> {
        self.planned.as_mut().map(std::mem::take).unwrap_or_default()
    }

    pub(crate) fn take_links(&mut self) -> Vec<PictureLinks> {
        std::mem::take(&mut self.links)
    }

    /// Whether every picture so far has all of its slices and both fields.
    pub(crate) const fn is_between_frames(&self) -> bool {
        self.current.is_none() && self.half.is_none()
    }

    /// Numbers of the buffers that later pictures may refer to.
    pub(crate) fn references(&self) -> impl Iterator<Item = u64> {
        self.references.present().map(|buffer| buffer.number.into())
    }

    /// The parameters of the pictures that are decoded now.
    pub(crate) fn sequence(&self) -> Option<&Sequence> {
        self.sequence.as_deref()
    }

    /// Takes one unit with its header, at `offset` of the file.
    pub(crate) fn decode(&mut self, unit: &[u8], offset: u64, pts: Option<i64>) -> Result<()> {
        let Some((&header, payload)) = unit.split_first() else {
            return Ok(());
        };
        match unit_type(header) {
            UnitType::Slice | UnitType::IdrSlice | UnitType::SliceHeaders => self.add_slice(unit, offset, pts),
            UnitType::IntraCoefficients => self.add_coefficients(payload, |partitions| &mut partitions.intra),
            UnitType::InterCoefficients => self.add_coefficients(payload, |partitions| &mut partitions.inter),
            UnitType::SequenceSet => {
                self.finish_picture();
                self.sets.add_sequence(&unescape(payload)).map(|_| ())
            }
            UnitType::SubsetSequenceSet => {
                self.sets.add_subset(&unescape(payload));
                Ok(())
            }
            UnitType::PictureSet => {
                self.finish_picture();
                self.sets.add_picture_set(&unescape(payload))
            }
            UnitType::Message => {
                self.refresh.announce(unit);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn add_slice(&mut self, unit: &[u8], offset: u64, pts: Option<i64>) -> Result<()> {
        let Some((&unit_header, payload)) = unit.split_first() else {
            return Ok(());
        };
        let payload = unescape(payload);
        let mut fields = Fields::new(&payload);
        let header = SliceHeader::parse(&mut fields, unit_header, |id| self.sets.picture_set(id))?;
        if header.redundant > 0 {
            return Ok(());
        }
        let partitions = if unit_type(unit_header) == UnitType::SliceHeaders {
            Some(Partitions::of_slice(fields.unsigned()?))
        } else {
            None
        };
        let position = fields.bits.position();
        if self
            .current
            .as_ref()
            .is_some_and(|current| header.starts_picture(&current.header))
        {
            self.finish_picture();
        }
        if self.current.is_none() {
            self.begin_picture(header.clone(), offset, pts);
        }
        let Some(current) = &self.current else { return Ok(()) };
        let lists = self.lists(&header, current.coded.orders);
        let shaded = self.shaded.as_ref().filter(|(_, slices)| slices.contains(&self.slices));
        let shade = shaded.map(|&(shade, _)| shade);
        self.slices += 1;
        let unit = if self.planned.is_some() { unit } else { &[] };
        if let Some(current) = &mut self.current {
            current.coded.slices.push(CodedSlice {
                header,
                payload: payload.into_owned(),
                position,
                partitions,
                offset,
                lists,
                unit: unit.to_vec(),
                shade,
            });
        }
        Ok(())
    }

    /// Gives a slice the coefficients that come in a unit of their own, clauses 7.3.2.9.2 and 7.3.2.9.3.
    fn add_coefficients(
        &mut self,
        payload: &[u8],
        place: impl FnOnce(&mut Partitions) -> &mut Option<Partition>,
    ) -> Result<()> {
        const NO_SLICE: Fault = Fault::Invalid("H.264 partition without the headers of its slice");
        let payload = unescape(payload);
        let mut fields = Fields::new(&payload);
        let number = fields.unsigned()?;
        let current = self.current.as_mut().ok_or(NO_SLICE)?;
        let set = &current.header.set;
        let colour_plane = if set.sequence.format.separate_planes {
            fields.bits(2)?
        } else {
            0
        };
        if set.has_redundant_slices && fields.unsigned()? > 0 {
            return Ok(());
        }
        let position = fields.bits.position();
        let mut slices = current.coded.slices.iter_mut().rev();
        let partitions = slices
            .find_map(|slice| {
                let partitions = slice.partitions.as_mut()?;
                (partitions.number == number && slice.header.colour_plane == colour_plane).then_some(partitions)
            })
            .ok_or(NO_SLICE)?;
        *place(partitions) = Some(Partition {
            payload: payload.into_owned(),
            position,
        });
        Ok(())
    }

    fn begin_picture(&mut self, header: SliceHeader, offset: u64, pts: Option<i64>) {
        let sequence = Arc::clone(header.sequence());
        if self.sequence.as_ref() != Some(&sequence) {
            self.begin_sequence(&sequence);
        }
        let is_idr = header.restart.is_some();
        if is_idr {
            self.start = Start::Proper;
        } else if self.previous.is_some_and(|previous| previous != header.frame_num) {
            self.fill_gap(&header, &sequence);
        }
        let orders = self.counter.next(
            &sequence,
            &Place {
                frame_num: header.frame_num,
                is_idr,
                is_reference: header.is_reference,
                fields: header.order,
            },
        );
        let order = (header.field).map_or(orders[0].min(orders[1]), |field| orders[field as usize]);
        let is_first = self.previous.is_none() && self.half.is_none() && !self.rules.stops_at_fault;
        let is_complete = self.refresh.next(&header, order, is_first);
        if self.previous.is_none() && header.kind.is_intra() {
            self.first_order = Some(order);
        }
        let first = self.half.take_if(|half| completes(&half.header, &header));
        let is_second_field = first.is_some();
        let (buffer, orders, pts) = if let Some(half) = first {
            let index = header.field.map_or(0, |field| field as usize);
            let mut both = half.orders;
            both[index] = orders[index];
            (half.buffer, both, half.pts)
        } else {
            self.finish_half();
            (self.new_buffer(&sequence, header.field.is_some()), orders, pts)
        };
        if !is_complete {
            buffer.mark_damaged();
        }
        let substitute = self.references.present().rfind(|buffer| !buffer.is_left_out());
        let substitute = substitute.map(Arc::clone);
        self.current = Some(Current {
            coded: CodedPicture {
                substitute: substitute.filter(|substitute| substitute.number != buffer.number),
                buffer,
                field: header.field,
                orders,
                slices: Vec::new(),
                rules: Rules {
                    needs_references: self.start == Start::Proper
                        && (self.rules.needs_references || !self.rules.stops_at_fault),
                    ..self.rules
                },
                offset,
            },
            header,
            is_second_field,
            pts,
        });
    }

    fn begin_sequence(&mut self, sequence: &Arc<Sequence>) {
        self.finish_half();
        self.output.restart();
        self.references.clear();
        self.references.set_capacity(sequence.reference_frames);
        self.previous = None;
        self.first_order = None;
        self.start = if self.rules.needs_references {
            Start::Proper
        } else {
            Start::Unknown
        };
        self.output
            .set_depth(match (&sequence.order, sequence.display.reordered_frames) {
                (OrderCount::Decoding, _) => 0,
                (_, Some(frames)) => frames as usize,
                (_, None) => sequence.buffer_frames as usize,
            });
        self.sequence = Some(Arc::clone(sequence));
    }

    fn new_buffer(&mut self, sequence: &Arc<Sequence>, is_split: bool) -> Buffer {
        const NUMBERS: u32 = 1 << 29;
        // zero stands for no picture
        self.last_buffer = self.last_buffer % NUMBERS + 1;
        Arc::new(FrameBuffer::new(self.last_buffer, sequence, is_split))
    }

    /// Something to refer to when the stream has nothing.
    fn any_picture(&mut self) -> Buffer {
        if let Some(newest) = self.references.present().next_back() {
            return Arc::clone(newest);
        }
        let Some(sequence) = self.sequence.clone() else {
            unreachable!("pictures belong to a sequence");
        };
        let buffer = self.new_buffer(&sequence, false);
        buffer.fill(self.rules.unknown);
        buffer
    }

    /// Clause 8.2.5.2: puts frames in the place of numbers that the stream left out.
    fn fill_gap(&mut self, header: &SliceHeader, sequence: &Sequence) {
        let cycle = 1_u32 << sequence.frame_num_bits;
        let Some(previous) = self.previous else { return };
        let missing = (header.frame_num + cycle - previous - 1) % cycle;
        // more than fit push each other out
        let first = missing.saturating_sub(sequence.reference_frames.max(1));
        for index in first..missing {
            let frame_num = (previous + 1 + index) % cycle;
            let orders = self.counter.skip(sequence, frame_num);
            let finished = Finished {
                numbers: Numbers {
                    current: frame_num,
                    cycle: cycle as i32,
                },
                field: None,
                orders,
                is_second_field: false,
                is_absent: true,
            };
            let picture = self.any_picture();
            self.references.finish(picture, &finished, &Markings::SlidingWindow);
            self.previous = Some(frame_num);
        }
    }

    fn lists(&mut self, header: &SliceHeader, orders: Orders) -> [Vec<Option<Listed<Buffer>>>; 2] {
        let sequence = header.sequence();
        let request = Request {
            kind: header.kind,
            numbers: numbers(header),
            field: header.field,
            order: header
                .field
                .map_or(orders[0].min(orders[1]), |field| orders[field as usize]),
            lengths: header.references,
            changes: &header.changes,
            skips_absent: matches!(sequence.order, OrderCount::Coded { .. }),
            needs_all: !sequence.allows_gaps,
        };
        let mut lists = self.references.lists(&request);
        if lists.iter().flatten().any(Option::is_none) {
            let picture = self.any_picture();
            let is_own = (self.current.as_ref()).is_some_and(|current| current.coded.buffer.number == picture.number);
            // of the current frame only the first field is there
            let field = header.field.map(|field| if is_own { field.opposite() } else { field });
            for entry in lists.iter_mut().flatten().filter(|entry| entry.is_none()) {
                *entry = Some(Listed::substitute(Arc::clone(&picture), field, orders));
            }
        }
        lists
    }

    /// Nothing more comes for the picture.
    pub(crate) fn finish_picture(&mut self) {
        let Some(current) = self.current.take() else { return };
        let Current {
            header,
            coded,
            is_second_field,
            pts,
        } = current;
        let buffer = Arc::clone(&coded.buffer);
        let mut orders = coded.orders;
        self.decode_picture(coded, is_second_field);
        if self.rules.stops_at_fault {
            let sequence = header.sequence();
            let count = sequence.width * sequence.height / if header.field.is_some() { 2 } else { 1 };
            let lost = buffer.lost_blocks().map_or(0, |lost| lost.count);
            self.last_decoded = count.saturating_sub(lost);
        }
        let forgets_all = header.markings.forgets_all();
        if header.is_reference {
            self.count_reference(&header, is_second_field);
            if forgets_all {
                orders = self.counter.restart(orders, header.field);
            }
            let finished = Finished {
                numbers: numbers(&header),
                field: header.field,
                orders,
                is_second_field,
                is_absent: false,
            };
            self.references.finish(Arc::clone(&buffer), &finished, &header.markings);
            self.previous = Some(if forgets_all { 0 } else { header.frame_num });
        } else if self.previous.is_none() {
            // the numbers that follow do not tell what was lost before
            self.previous = Some(header.frame_num);
        }
        if (header.restart.is_some() || forgets_all) && !is_second_field {
            self.output.restart();
        }
        if header.field.is_some() && !is_second_field {
            self.half = Some(Half {
                buffer,
                header,
                orders,
                pts,
            });
            return;
        }
        let order = orders[0].min(orders[1]);
        if self.start != Start::Proper && self.first_order.is_some_and(|first| order < first) {
            // it was predicted from pictures before the beginning of the stream
            return;
        }
        self.output.push(Shown {
            buffer,
            order,
            pts,
            only: None,
        });
    }

    fn decode_picture(&mut self, coded: CodedPicture, is_second_field: bool) {
        if let Some(planned) = &mut self.planned {
            planned.push(Planned {
                coded,
                is_second_field,
                stored: self.references.stored().to_vec(),
            });
            return;
        }
        let sources = || {
            let lists = coded.slices.iter().flat_map(|slice| &slice.lists);
            lists.flatten().flatten().map(|listed| &listed.picture)
        };
        let numbers = sources().map(|buffer| u64::from(buffer.number)).collect();
        self.links.push((coded.buffer.number.into(), numbers));
        if self.leaves_out {
            coded.buffer.leave_out();
            return;
        }
        // damage or a wrong plan; without samples the picture would wait for them forever
        sources()
            .filter(|buffer| buffer.is_left_out())
            .for_each(|buffer| buffer.fill(self.rules.unknown));
        self.workers.decode(coded);
    }

    /// From some picture on nothing refers to what was before the first one.
    fn count_reference(&mut self, header: &SliceHeader, is_second_field: bool) {
        self.start = match self.start {
            Start::Unknown if header.kind.is_intra() => Start::AfterIntra { frames: 0 },
            Start::AfterIntra { frames } if !is_second_field => {
                if frames >= header.sequence().reference_frames {
                    Start::Proper
                } else {
                    Start::AfterIntra { frames: frames + 1 }
                }
            }
            other => other,
        };
    }

    /// Shows a field whose other one never came.
    fn finish_half(&mut self) {
        let Some(half) = self.half.take() else { return };
        let Some(field) = half.header.field else { return };
        self.workers.wait();
        half.buffer.fill(self.rules.unknown);
        self.output.push(Shown {
            buffer: half.buffer,
            order: half.orders[field as usize],
            pts: half.pts,
            only: Some(field),
        });
    }

    /// Ends the stream: everything is shown.
    pub(crate) fn finish(&mut self) {
        self.finish_picture();
        self.finish_half();
        self.output.restart();
        self.workers.wait();
    }

    pub(crate) fn take_faults(&mut self) -> Vec<LocatedFault> {
        self.workers.take_faults()
    }

    pub(crate) fn take_frame(&mut self) -> Option<Frame> {
        self.take_shown().map(|shown| shown.to_frame())
    }

    pub(crate) fn take_shown(&mut self) -> Option<Shown> {
        self.output.take()
    }

    pub(crate) fn skip_frame(&mut self) -> bool {
        self.output.take().is_some()
    }
}

fn numbers(header: &SliceHeader) -> Numbers {
    Numbers {
        current: header.frame_num,
        cycle: 1 << header.sequence().frame_num_bits,
    }
}

/// Whether two pictures are the fields of one frame.
fn completes(first: &SliceHeader, second: &SliceHeader) -> bool {
    first.field.map(Parity::opposite) == second.field
        && first.frame_num == second.frame_num
        && first.is_reference == second.is_reference
        && !first.markings.forgets_all()
        && (second.restart.is_none() || second.restart == first.restart)
}

#[cfg(test)]
pub(crate) mod tests;
