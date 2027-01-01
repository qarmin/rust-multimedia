//! MPEG-2 (ISO/IEC 13818-2) and MPEG-1 (ISO/IEC 11172-2) decoder written from the standards, without the scalable
//! extensions.

#![expect(
    clippy::indexing_slicing,
    reason = "all indices follow from the picture size and from tables; a mistake is caught by `Guarded`"
)]

mod block;
#[cfg(all(test, feature = "containers"))]
mod corpus_tests;
mod header;
mod motion;
mod slice;
mod tables;

use std::{collections::BTreeMap, sync::LazyLock};

use header::{Kind, Picture, Refusal, Sequence, read_extension};
use slice::{Canvas, MISSING_REFERENCE, SliceDecoder, Tables};

use crate::decoders::common::{
    Shade, VideoDecoder,
    blocks::{
        bits::BitReader,
        has_foreign_start,
        order::Order,
        picture::{Lines, into_frame, to_frame},
        sections,
    },
    error::{Error, Result},
    interrupt,
    limits::Limits,
    media::{Frame, Packet},
    parallel,
};

static TABLES: LazyLock<Tables> = LazyLock::new(Tables::new);

const PICTURE: u8 = 0;
const FIRST_SLICE: u8 = 1;
const LAST_SLICE: u8 = 0xAF;
const USER_DATA: u8 = 0xB2;
const SEQUENCE: u8 = 0xB3;
const EXTENSION: u8 = 0xB5;
const SEQUENCE_END: u8 = 0xB7;
const GROUP: u8 = 0xB8;

/// Zeros at the end of a stream, which some programs put into a packet of their own.
const MAX_PADDING_BYTES: usize = 16;

fn kinds(data: &[u8]) -> impl Iterator<Item = Kind> {
    sections(data)
        .filter(|&(_, code, _)| code == PICTURE)
        .filter_map(|(_, _, body)| Kind::of(body))
}

/// Size of the picture if this is a sequence header, the start code left out.
pub fn picture_size(unit: &[u8]) -> Option<(u32, u32)> {
    let (&SEQUENCE, body) = unit.split_first()? else {
        return None;
    };
    let sequence = Sequence::parse(&mut BitReader::new(body));
    Some(sequence.map_or((0, 0), |sequence| (sequence.width, sequence.height)))
}

/// Whether the header of a group, the start code left out, says that its first pictures can do without the group before.
fn is_closed(body: &[u8]) -> bool {
    const CLOSED_AND_NOT_BROKEN: u8 = 0b10;
    const TIME_CODE_BYTES: usize = 3;
    body.get(TIME_CODE_BYTES)
        .is_some_and(|last| last >> 5 & 3 == CLOSED_AND_NOT_BROKEN)
}

/// Whether the picture in the data begins a group that needs nothing from before it.
pub fn begins_closed_group(data: &[u8]) -> bool {
    let mut groups = sections(data).filter(|&(_, code, _)| code == GROUP);
    groups.next().is_some_and(|(_, _, body)| is_closed(body))
}

pub fn starts_with_key_frame(data: &[u8]) -> bool {
    kinds(data).next() == Some(Kind::Intra)
}

pub fn is_bidirectional(data: &[u8]) -> bool {
    let mut kinds = kinds(data).peekable();
    kinds.peek().is_some() && kinds.all(|kind| kind == Kind::Bidirectional)
}

/// Everything before the first picture if a sequence header is there.
pub fn headers(data: &[u8]) -> Option<&[u8]> {
    let mut has_sequence = false;
    let mut end = data.len();
    for (at, code, _) in sections(data) {
        has_sequence |= code == SEQUENCE;
        if code == PICTURE {
            end = at;
            break;
        }
    }
    data.get(..end).filter(|_| has_sequence)
}

/// A frame that is being decoded.
struct Current {
    header: Picture,
    canvas: Canvas,
    sequence: Sequence,
    /// Offset of its start code.
    offset: u64,
    is_second_field: bool,
    damaged: bool,
    /// Belongs to pictures before the start of the stream.
    is_left_out: bool,
    /// Its group is said to need nothing from before the start of the stream, which not all programs that cut files keep.
    may_need_past: bool,
}

pub struct Mpeg2Decoder {
    limits: Limits,
    sequence: Option<Sequence>,
    /// Header of a picture whose slices did not begin yet.
    announced: Option<(Picture, u64)>,
    current: Option<Current>,
    /// Past and future reference.
    references: [Option<Canvas>; 2],
    /// Pictures at the start of the current group are not predicted from the one before it.
    is_closed_group: bool,
    order: Order,
    threads: usize,
    /// See [`VideoDecoder::only_check`].
    only_checks: bool,
    /// See [`VideoDecoder::shade_unknown`].
    unknown: Option<Shade>,
}

/// The last byte of the start code, what follows it and the offset of the code.
type Slice<'d> = (u8, &'d [u8], u64);

fn convert(refusal: Refusal, offset: u64) -> Error {
    match refusal {
        Refusal::Malformed(what) => Error::Malformed { what, offset },
        Refusal::Unsupported(what) => Error::Unsupported(format!("MPEG-2 {what}")),
    }
}

impl Mpeg2Decoder {
    pub fn new(config: &[u8], limits: Limits) -> Result<Self> {
        let mut decoder = Self {
            limits,
            sequence: None,
            announced: None,
            current: None,
            references: [None, None],
            is_closed_group: false,
            order: Order::default(),
            threads: 1,
            only_checks: false,
            unknown: None,
        };
        decoder.configure(config)?;
        Ok(decoder)
    }

    fn configure(&mut self, config: &[u8]) -> Result<()> {
        for (offset, code, body) in sections(config) {
            if matches!(code, SEQUENCE | EXTENSION) {
                self.section(code, body, offset as u64)?;
            }
        }
        Ok(())
    }

    fn section(&mut self, code: u8, body: &[u8], offset: u64) -> Result<()> {
        let mut bits = BitReader::new(body);
        if !matches!(code, USER_DATA | EXTENSION) {
            self.finish_picture()?;
        }
        match code {
            PICTURE => {
                let is_mpeg2 = self.sequence.as_ref().is_some_and(|sequence| !sequence.is_mpeg1);
                let picture = Picture::parse(&mut bits, is_mpeg2).map_err(|refusal| convert(refusal, offset))?;
                self.announced = Some((picture, offset));
                Ok(())
            }
            SEQUENCE => {
                let sequence = Sequence::parse(&mut bits).map_err(|refusal| convert(refusal, offset))?;
                self.sequence = Some(sequence);
                Ok(())
            }
            EXTENSION => {
                let Some(sequence) = &mut self.sequence else {
                    return Ok(());
                };
                let picture = self.announced.as_mut().map(|(picture, _)| picture);
                read_extension(&mut bits, sequence, picture).map_err(|refusal| convert(refusal, offset))
            }
            GROUP => {
                self.is_closed_group = is_closed(body);
                Ok(())
            }
            SEQUENCE_END | USER_DATA => Ok(()),
            _ => Err(Error::Malformed {
                what: "MPEG-2 start code",
                offset,
            }),
        }
    }

    /// Gets ready for the slices of the announced picture.
    fn start_picture(&mut self, header: Picture, offset: u64) -> Result<()> {
        let malformed = |what| Err(Error::Malformed { what, offset });
        let Some(sequence) = self.sequence.clone() else {
            return malformed("MPEG-2 picture without a sequence header");
        };
        self.limits.check_frame_size(sequence.width, sequence.height)?;
        header.check_ranges().map_err(|refusal| convert(refusal, offset))?;
        let per_field = if header.lines == Lines::Frame { 1 } else { 2 };
        if !sequence.rows().is_multiple_of(per_field) {
            return malformed("MPEG-2 field of a frame that has none");
        }
        let count = sequence.columns() * sequence.rows() / per_field;
        let mut result = Ok(());
        if let Some(mut first) = self.current.take() {
            let is_pair = header.lines != Lines::Frame
                && header.lines != first.header.lines
                && !first.is_second_field
                && first.sequence.has_same_layout(&sequence)
                && (header.kind == Kind::Bidirectional) == (first.header.kind == Kind::Bidirectional);
            if is_pair {
                first.header = header;
                first.sequence = sequence;
                first.offset = offset;
                first.is_second_field = true;
                first.canvas.done = vec![false; count];
                self.current = Some(first);
                return Ok(());
            }
            result = malformed("MPEG-2 field without the other one of its frame");
            first.damaged = true;
            self.complete(first);
        }
        let mut canvas = Canvas::new(&sequence, !self.only_checks);
        canvas.done = vec![false; count];
        let is_other_size = |reference: &Canvas| {
            let sizes = |canvas: &Canvas| canvas.planes.each_ref().map(|plane| (plane.width, plane.height));
            sizes(reference) != sizes(&canvas)
        };
        if self.references.iter().flatten().any(is_other_size) {
            self.references = [None, None];
        }
        if let Some(shade) = self.unknown
            && header.kind != Kind::Bidirectional
            && self.references[1].is_none()
        {
            self.references[1] = Some(canvas.shaded(shade));
        }
        if let Some(shade) = self.unknown {
            // the other field may never come
            canvas.planes = canvas.shaded(shade).planes;
        }
        let [older, newer] = self.references.each_ref().map(Option::is_some);
        let lacks_one = header.kind == Kind::Bidirectional && !(older && newer);
        let may_need_past = lacks_one && newer && self.is_closed_group;
        self.current = Some(Current {
            is_left_out: lacks_one && !may_need_past,
            may_need_past,
            header,
            canvas,
            sequence,
            offset,
            is_second_field: false,
            damaged: false,
        });
        result
    }

    /// Decodes slices that follow each other and returns the first error.
    fn slices(&mut self, slices: &[Slice<'_>]) -> Result<()> {
        let Some(&(_, _, first_offset)) = slices.first() else {
            return Ok(());
        };
        let announced = self.announced.take();
        let result = announced.map_or(Ok(()), |(header, offset)| self.start_picture(header, offset));
        let Some(current) = &mut self.current else {
            return result.and(Err(Error::Malformed {
                what: "MPEG-2 slice without a picture header",
                offset: first_offset,
            }));
        };
        if current.is_left_out {
            return result;
        }
        let [older, newer] = self
            .references
            .each_ref()
            .map(|canvas| canvas.as_ref().map(|canvas| &canvas.planes));
        let decoder = SliceDecoder {
            tables: &TABLES,
            sequence: &current.sequence,
            picture: &current.header,
            references: if current.header.kind == Kind::Bidirectional {
                [older, newer]
            } else {
                [newer, None]
            },
            is_second_field: current.is_second_field,
            has_samples: !self.only_checks,
            distrusts_faults: self.unknown.is_some(),
        };
        let Err((_, what, offset)) = decode_slices(&decoder, &mut current.canvas, slices, self.threads) else {
            return result;
        };
        if current.may_need_past && what == MISSING_REFERENCE {
            current.is_left_out = true;
            return result;
        }
        current.damaged = true;
        result.and(Err(Error::Malformed { what, offset }))
    }

    /// Called when no slice of the current picture can follow. A first field stays until its other one is there.
    fn finish_picture(&mut self) -> Result<()> {
        if let Some((_, offset)) = self.announced.take() {
            return Err(Error::Malformed {
                what: "MPEG-2 picture without slices",
                offset,
            });
        }
        let Some(current) = &mut self.current else {
            return Ok(());
        };
        let mut result = Ok(());
        if !current.is_left_out && current.canvas.done.contains(&false) {
            if !current.damaged {
                result = Err(Error::Malformed {
                    what: "MPEG-2 picture with missing slices",
                    offset: current.offset,
                });
            }
            current.damaged = true;
            if let Some(past) = self.references[1].as_ref().filter(|_| !self.only_checks) {
                let columns = current.sequence.columns();
                current.canvas.conceal(&past.planes, columns, current.header.lines);
            }
        }
        if current.header.lines != Lines::Frame && !current.is_second_field {
            current.canvas.done.fill(true);
        } else if let Some(current) = self.current.take() {
            self.complete(current);
        }
        result
    }

    fn complete(&mut self, current: Current) {
        if current.is_left_out {
            self.order.drop_earliest_time();
            return;
        }
        let sequence = &current.sequence;
        let size = (sequence.width, sequence.height);
        let finished = |frame: Frame| Frame {
            pixel_aspect: sequence.pixel_aspect(),
            damaged: current.damaged,
            ..frame
        };
        if current.header.kind == Kind::Bidirectional {
            let frame = into_frame(current.canvas.planes, size, sequence.chroma, sequence.color);
            self.order.show(finished(frame));
        } else {
            let frame = to_frame(&current.canvas.planes, size, sequence.chroma, sequence.color);
            self.order.add_reference(finished(frame));
            self.references.swap(0, 1);
            self.references[1] = Some(current.canvas);
        }
    }
}

/// The number of a slice, what is wrong with it and its offset.
type Failure = (usize, &'static str, u64);

/// Decodes slices, those of a frame on several threads: each stays in its row of macroblocks, so that rows do not depend on each other. Returns the first failure.
fn decode_slices(
    decoder: &SliceDecoder<'_>,
    canvas: &mut Canvas,
    slices: &[Slice<'_>],
    threads: usize,
) -> std::result::Result<(), Failure> {
    let columns = decoder.sequence.columns();
    let mut rows = BTreeMap::<usize, Vec<_>>::new();
    let is_split = threads > 1 && decoder.picture.lines == Lines::Frame && !decoder.sequence.is_mpeg1;
    let mut first_failure = Ok(());
    for (index, &(position, body, offset)) in slices.iter().enumerate() {
        if interrupt::requested() {
            break;
        }
        let mut bits = BitReader::new(body);
        let row = decoder.row(position, &mut bits);
        if is_split {
            rows.entry(row).or_default().push((index, bits, offset));
        } else if let Err(what) = decoder.decode(canvas, row, &mut bits) {
            first_failure = first_failure.and(Err((index, what, offset)));
        }
    }
    let whole = &*canvas;
    let decoded = parallel::map(threads, rows.into_iter().collect(), |(row, slices)| {
        let mut canvas = whole.row(row, columns);
        let mut first_failure = Ok(());
        for (index, mut bits, offset) in slices.into_iter().filter(|_| !interrupt::requested()) {
            if let Err(what) = decoder.decode(&mut canvas, row, &mut bits) {
                first_failure = first_failure.and(Err((index, what, offset)));
            }
        }
        (canvas, first_failure)
    });
    for (row, _) in &decoded {
        canvas.put_row(row, columns);
    }
    let failures = decoded.into_iter().filter_map(|(_, result)| result.err());
    failures.min_by_key(|&(index, ..)| index).map_or(first_failure, Err)
}

impl VideoDecoder for Mpeg2Decoder {
    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if let Some(config) = &packet.new_config {
            self.configure(config)?;
        }
        if packet.data.is_empty() {
            return Ok(());
        }
        let waits_for_field = self.current.is_some();
        let mut first_error = None;
        if !waits_for_field && kinds(&packet.data).next().is_some() {
            self.order.add_time(packet.pts);
        }
        let mut has_sections = false;
        let mut slices = Vec::new();
        for (at, code, body) in sections(&packet.data) {
            has_sections = true;
            let offset = packet.offset + at as u64;
            if matches!(code, FIRST_SLICE..=LAST_SLICE) {
                slices.push((code, body, offset));
                continue;
            }
            let decoded = self.slices(&slices);
            slices.clear();
            if let Err(error) = decoded.and(self.section(code, body, offset)) {
                first_error.get_or_insert(error);
            }
        }
        if let Err(error) = self.slices(&slices) {
            first_error.get_or_insert(error);
        }
        if let Err(error) = self.finish_picture() {
            first_error.get_or_insert(error);
        }
        let is_padding = packet.data.len() <= MAX_PADDING_BYTES && packet.data.iter().all(|&byte| byte == 0);
        if !has_sections && !is_padding {
            return Err(Error::Malformed {
                what: "MPEG-2 packet without a start code",
                offset: packet.offset,
            });
        }
        if first_error.is_none() && has_sections && has_foreign_start(&packet.data) {
            first_error = Some(Error::Malformed {
                what: "MPEG-2 packet that does not begin with a start code",
                offset: packet.offset,
            });
        }
        first_error.map_or(Ok(()), Err)
    }

    fn receive(&mut self) -> Option<Frame> {
        self.order.next_frame()
    }

    fn flush(&mut self) -> Result<()> {
        let result = self.finish_picture();
        if let Some(mut field) = self.current.take() {
            field.damaged = true;
            let offset = field.offset;
            self.complete(field);
            self.order.flush();
            return result.and(Err(Error::Malformed {
                what: "MPEG-2 field without the other one of its frame",
                offset,
            }));
        }
        self.order.flush();
        result
    }

    fn only_check(&mut self) {
        self.only_checks = true;
    }

    fn set_threads(&mut self, count: usize) {
        self.threads = count;
    }

    fn shade_unknown(&mut self, shade: Shade) {
        self.unknown = Some(shade);
        self.order.keep_own_times();
    }
}
