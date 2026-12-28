//! Copies the good frames, puts silence between them and describes the stream anew.

use md5::{Digest, Md5};

use super::{Change, ChangeKind, Changes, DamagedSound, RepairOptions};
use crate::{
    codecs::flac::{
        FrameDecoder, FrameHeader, StreamFormat,
        rewrite::{MAX_NUMBER, renumber, silence},
    },
    containers::{
        Demuxer,
        flac::{FlacDemuxer, FlacWriter, Numbering},
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    output::Output,
    samples::{AudioBuffer, samples_to_time, time_to_samples},
};

/// Length of silent frames where the stream does not fix one.
const SILENT_BLOCK: u16 = 4096;
/// The shortest frame that is allowed in front of others.
const MIN_BLOCK: u16 = 16;
/// Bounds what a damaged number of a frame can add to the file.
const MAX_SILENCE_BYTES: u64 = 1 << 22;

/// Sound that cannot be saved.
#[derive(Debug, Clone, Copy)]
enum Piece {
    /// Samples of which nothing is left.
    Missing(u64),
    Frame {
        offset: u64,
        len: usize,
        header: FrameHeader,
    },
}

/// Damaged pieces that follow each other.
#[derive(Debug, Default)]
struct Run {
    pieces: Vec<Piece>,
    samples: u64,
    /// Place and first sample in the old file.
    start: Option<(u64, u64)>,
}

impl Run {
    fn add(&mut self, piece: Piece, offset: u64, sample: u64) {
        self.start.get_or_insert((offset, sample));
        self.samples += match piece {
            Piece::Missing(samples) => samples,
            Piece::Frame { header, .. } => u64::from(header.block_size),
        };
        self.pieces.push(piece);
    }
}

struct Rebuilder<'w, 'o> {
    writer: FlacWriter<'w>,
    numbering: Numbering,
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    first_sample: u64,
    sample_rate: u32,
    /// `None` when damaged frames are kept, which have no exact sound.
    md5: Option<Md5>,
    silence_left: u64,
    silence_bytes_left: u64,
    /// Room for the next frame to write.
    frame: Vec<u8>,
}

/// Start of a good frame, whose rate and bits are taken for silent ones.
#[derive(Clone, Copy)]
struct Model {
    start: [u8; FrameHeader::MAX_BYTES],
    header: FrameHeader,
    format: StreamFormat,
}

impl Model {
    fn new(frame: &[u8], header: FrameHeader, format: StreamFormat) -> Self {
        let mut start = [0; FrameHeader::MAX_BYTES];
        start.iter_mut().zip(frame).for_each(|(to, from)| *to = *from);
        Self { start, header, format }
    }
}

pub(super) fn write(
    input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let mut demuxer = FlacDemuxer::open(input, start)?;
    let sample_rate = demuxer.format().sample_rate;
    let frames = demuxer.frames();
    let (blocks, has_all) = demuxer.blocks();
    let blocks = blocks.to_vec();
    if !has_all {
        changes.push(Change::new(ChangeKind::MetadataRemoved, Some(start)));
    }
    changes.push(Change::new(ChangeKind::DescriptionRewritten, Some(start)));

    let rebuilder = Rebuilder {
        numbering: demuxer.numbering(),
        first_sample: demuxer.first_sample(),
        sample_rate,
        writer: FlacWriter::new(out, demuxer.input(), &blocks)?,
        options,
        changes,
        md5: Some(Md5::new()),
        silence_left: time_to_samples(options.control.limits.max_silence, sample_rate),
        silence_bytes_left: MAX_SILENCE_BYTES,
        frame: Vec::new(),
    };
    let mut out = rebuilder.copy_frames(&mut demuxer)?;
    let size = demuxer.source_size();
    out.copy(demuxer.input(), frames.end..size)?;
    out.flush()
}

impl<'w> Rebuilder<'w, '_> {
    fn copy_frames(mut self, demuxer: &mut FlacDemuxer<'_>) -> Result<Output<'w>> {
        let control = self.options.control.clone();
        let size = demuxer.source_size();
        let mut decoder = FrameDecoder::default();
        let mut samples = AudioBuffer::default();
        let mut bytes = Vec::new();
        let mut good_frame = Vec::new();
        let mut stream = demuxer.format();
        let mut expected = self.first_sample;
        let mut run = Run::default();
        let mut foreign = None;
        let mut end = demuxer.frames().start;
        let mut model = None;
        let mut format = None;
        loop {
            let packet = match demuxer.next_packet() {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(error) if error.is_damage() => {
                    foreign = foreign.or(error.offset());
                    continue;
                }
                Err(error) => return Err(error),
            };
            let (data, offset) = (&*packet.data, packet.offset);
            end = offset + data.len() as u64;
            control.report(offset, size);
            let Some(header) = FrameHeader::parse(data) else {
                continue;
            };
            stream = header.format(Some(stream)).unwrap_or(stream);
            let missing = self.numbering.sample(&header).saturating_sub(expected);
            let foreign = foreign.take();
            if missing > 0 {
                run.add(Piece::Missing(missing), foreign.unwrap_or(offset), expected);
            } else if foreign.is_some() {
                self.changes.push(Change::new(ChangeKind::ForeignBytesRemoved, foreign));
            }
            let first = expected + missing;
            expected = first.saturating_add(u64::from(header.block_size));

            if decoder.decode(data, Some(stream), None, &mut samples).is_err() {
                let len = data.len();
                run.add(Piece::Frame { offset, len, header }, offset, first);
                continue;
            }
            good_frame.clear();
            good_frame.extend(data);
            let good = Model::new(data, header, stream);
            let is_start = model.is_none();
            format.get_or_insert(stream);
            let model = *model.insert(good);
            let is_dropped = is_start && self.options.trim_start;
            self.end_run(&mut run, &model, is_dropped, demuxer.input())?;
            self.write_frame(&good_frame, &header)?;
            if let Some(md5) = &mut self.md5 {
                bytes.clear();
                samples.write_bytes(&mut bytes);
                md5.update(&bytes);
            }
        }
        if end < demuxer.frames().end {
            self.changes
                .push(Change::new(ChangeKind::ForeignBytesRemoved, Some(end)));
        }
        let (Some(model), Some(format)) = (model, format) else {
            return Err(Error::new(ErrorKind::Damaged, "no frame of the file is whole"));
        };
        self.end_run(&mut run, &model, self.options.trim_end, demuxer.input())?;
        self.writer.finish(format, self.md5.map(|md5| md5.finalize().into()))
    }

    /// The number of the next frame.
    fn number(&self) -> Result<u64> {
        let number = self.numbering.number_of(self.writer.samples());
        number
            .filter(|&number| number <= MAX_NUMBER)
            .ok_or_else(|| Error::unsupported("repairing a stream whose numbered frames have different lengths"))
    }

    /// Writes a frame of the old file under the number that it has in the new one.
    fn write_frame(&mut self, frame: &[u8], header: &FrameHeader) -> Result<()> {
        let number = self.number()?;
        self.frame.clear();
        renumber(frame, header, number, &mut self.frame);
        self.writer.write_frame(&self.frame, header.block_size)
    }

    /// Writes what takes the place of damaged pieces.
    fn end_run(&mut self, run: &mut Run, model: &Model, is_dropped: bool, input: &mut Input<'_>) -> Result<()> {
        let Run {
            pieces,
            samples,
            start: Some((offset, first)),
        } = std::mem::take(run)
        else {
            return Ok(());
        };
        let kind = match self.options.damaged_sound {
            _ if is_dropped => ChangeKind::Removed,
            DamagedSound::Remove => ChangeKind::Removed,
            // A place that claims more than the file can hold is a damaged number, not missing sound.
            _ if samples > self.silence_left => ChangeKind::Removed,
            DamagedSound::Silence => ChangeKind::Silenced,
            DamagedSound::Keep => ChangeKind::Kept,
        };
        let time = |samples| samples_to_time(samples, self.sample_rate);
        self.changes.push(Change {
            time: Some(time(first.saturating_sub(self.first_sample))),
            duration: Some(time(samples)),
            ..Change::new(kind, Some(offset))
        });
        if kind == ChangeKind::Removed {
            return Ok(());
        }
        self.silence_left -= samples;
        for piece in pieces {
            match piece {
                Piece::Frame { offset, len, header } if kind == ChangeKind::Kept => {
                    self.md5 = None;
                    self.write_frame(input.exactly(offset, len, "a frame")?, &header)?;
                }
                Piece::Frame { header, .. } => self.write_silent_frame(model, header.block_size)?,
                Piece::Missing(samples) => self.write_silence(model, samples)?,
            }
        }
        Ok(())
    }

    fn write_silence(&mut self, model: &Model, mut samples: u64) -> Result<()> {
        let block = self.numbering.block();
        while samples > 0 {
            let mut len = samples.min(u64::from(block.unwrap_or(SILENT_BLOCK)));
            let rest = samples - len;
            if block.is_none() && (1..u64::from(MIN_BLOCK)).contains(&rest) {
                len -= u64::from(MIN_BLOCK);
            }
            self.write_silent_frame(model, len as u16)?;
            samples -= len;
        }
        Ok(())
    }

    fn write_silent_frame(&mut self, model: &Model, len: u16) -> Result<()> {
        let StreamFormat { channels, bits, .. } = model.format;
        let number = self.number()?;
        self.frame.clear();
        silence(&model.start, &model.header, bits, number, len, &mut self.frame);
        let left = self.silence_bytes_left.checked_sub(self.frame.len() as u64);
        self.silence_bytes_left = left.ok_or_else(|| Error::limit("the silence in the new file", MAX_SILENCE_BYTES))?;
        self.writer.write_frame(&self.frame, len)?;
        if let Some(md5) = &mut self.md5 {
            const ZEROS: [u8; 4096] = [0; 4096];
            let mut bytes = usize::from(len) * usize::from(channels) * usize::from(bits.div_ceil(8));
            while bytes > 0 {
                let part = ZEROS.get(..bytes).unwrap_or(&ZEROS);
                md5.update(part);
                bytes -= part.len();
            }
        }
        Ok(())
    }
}
