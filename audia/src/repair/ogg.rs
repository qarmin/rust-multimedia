//! Puts the good packets of Ogg into new pages, with silent ones where some are lost.

use super::{Change, ChangeKind, Changes, DamagedSound, Reference, RepairOptions};
use crate::{
    codecs::{
        self, Decoder,
        flac::{
            FrameHeader, StreamInfo,
            rewrite::{renumber, silence},
        },
        opus,
        speex::head::Head,
    },
    containers::{
        Demuxer,
        ogg::{
            OggDemuxer, Outline, PageWriter, Timing, copy_headers,
            headless::{Headed, with_headers},
        },
    },
    error::{Error, ErrorKind, Result},
    input::Input,
    media::{Packet, Trim},
    output::Output,
    samples::{AudioBuffer, samples_to_time, time_to_samples},
};

/// Silent packets in one page.
const PACKETS_OF_SILENCE: usize = 50;

/// A packet of the old file.
struct Old {
    data: Vec<u8>,
    offset: u64,
    /// Positions of its sound.
    start: i64,
    end: i64,
    trim: i64,
}

/// Writes one link.
struct Rebuilder<'o> {
    options: &'o RepairOptions,
    changes: &'o mut Changes,
    outline: Outline,
    /// `None` for Speex without its feature, whose packets are then only judged by the checksums of their pages.
    decoder: Option<Box<dyn Decoder>>,
    writer: PageWriter,
    /// Of the new packets.
    timing: Timing,
    /// Block of the last new packet of Vorbis.
    last_block: Option<u16>,
    /// End of the last packet in the new file.
    position: i64,
    /// The same in the old file.
    expected: i64,
    /// What has to be added to a position of the old file for one of the new file. They drift apart where sound is left out and where positions of the old file go back.
    drift: i64,
    /// A good frame of FLAC and the position of its first sample, less the one that its number tells.
    model: Option<(Vec<u8>, i64)>,
    /// Damaged packets that wait for the next good one.
    damaged: Vec<Old>,
    /// Place of lost sound.
    lost: Option<u64>,
    has_sound: bool,
    silence_left: i64,
    /// Samples by which the filled gap is too long, to be cut from the end.
    excess: i64,
}

/// Whether new headers can be made for a file without its own.
pub(super) fn is_headless(input: &mut Input<'_>, start: u64, options: &RepairOptions) -> Result<bool> {
    Ok(with_headers(&mut input.lend(), start, &of_references(options))?.is_some())
}

fn of_references(options: &RepairOptions) -> Vec<[&[u8]; 3]> {
    options.references.iter().filter_map(Reference::of_vorbis).collect()
}

pub(super) fn write(
    mut input: Input<'_>,
    start: u64,
    out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let Some(Headed { file, is_guessed }) = with_headers(&mut input, start, &of_references(options))? else {
        return write_links(input, start, out, options, changes);
    };
    let old_place = file.old_place();
    let mut of_rest = Changes::default();
    let kind = if is_guessed {
        ChangeKind::DescriptionGuessed
    } else {
        ChangeKind::DescriptionRewritten
    };
    of_rest.push(Change::new(kind, None));
    let input = Input::new(Box::new(file), options.control.clone());
    write_links(input, 0, out, options, &mut of_rest)?;
    changes.append_moved(of_rest, old_place);
    Ok(())
}

fn write_links(
    input: Input<'_>,
    start: u64,
    mut out: Output<'_>,
    options: &RepairOptions,
    changes: &mut Changes,
) -> Result<()> {
    let mut demuxer = OggDemuxer::open(input, start)?;
    // From now on frames in damaged pages are looked for.
    drop(demuxer.take_rescued());
    let size = demuxer.source_size();
    let mut samples = AudioBuffer::default();
    let mut index = 0;
    let mut has_sound = false;
    let mut end = start;
    while let Some(outline) = demuxer.outline(index)? {
        end = outline.end;
        if copy_headers(demuxer.input(), &outline, &mut out)? {
            let place = Some(outline.headers.start);
            changes.push(Change::new(ChangeKind::DescriptionRewritten, place));
        }
        let mut link = Rebuilder::new(outline, options, changes)?;
        let mut is_page_done = false;
        loop {
            let packet = match demuxer.next_packet_of(index) {
                Ok(Some(packet)) => packet,
                Ok(None) => break,
                Err(error) if error.is_damage() => {
                    link.lost = link.lost.or(error.offset());
                    if let Some(decoder) = &mut link.decoder {
                        decoder.reset();
                    }
                    link.add_rescued(demuxer.take_rescued(), &mut out)?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            options.control.report(packet.offset, size);
            let is_good = match link
                .decoder
                .as_mut()
                .map(|decoder| decoder.verify(&packet, &mut samples))
            {
                None | Some(Ok(())) => true,
                Some(Err(error)) if error.is_damage() => false,
                Some(Err(error)) => return Err(error),
            };
            let start = packet.time.unwrap_or_default().saturating_sub(link.outline.base);
            let old = Old {
                offset: packet.offset,
                start,
                end: start.saturating_add_unsigned(packet.duration.unwrap_or_default()),
                trim: i64::from(packet.trim.end),
                data: packet.data.into_owned(),
            };
            // Not earlier, because the last page has to be marked.
            if is_page_done && link.damaged.is_empty() && link.writer.has_packets() {
                link.writer.write(&mut out, false)?;
            }
            link.add(old, is_good, &mut out)?;
            is_page_done = demuxer.is_page_done();
        }
        has_sound |= link.finish(&mut out)?;
        index += 1;
    }
    if !has_sound {
        return Err(Error::new(ErrorKind::Damaged, "no packet of the file is whole"));
    }
    let unread = demuxer.unread();
    if !unread.is_empty() && options.damaged_sound != DamagedSound::Keep {
        changes.push(Change::new(ChangeKind::Removed, Some(unread.start)));
        end = unread.end;
    }
    out.copy(demuxer.input(), end..size)?;
    out.flush()
}

impl<'o> Rebuilder<'o> {
    fn new(outline: Outline, options: &'o RepairOptions, changes: &'o mut Changes) -> Result<Self> {
        let limit = time_to_samples(options.control.limits.max_silence, outline.track.sample_rate);
        let decoder = match outline.timing {
            Timing::Speex { .. } if cfg!(not(feature = "speex")) => None,
            _ => Some(codecs::open(&outline.track, &options.control)?),
        };
        Ok(Self {
            options,
            changes,
            decoder,
            writer: PageWriter::new(outline.serial, outline.first_page),
            timing: outline.timing.clone(),
            last_block: None,
            position: outline.first,
            expected: outline.first,
            drift: 0,
            model: None,
            damaged: Vec::new(),
            lost: None,
            has_sound: false,
            silence_left: i64::try_from(limit).unwrap_or(i64::MAX),
            excess: 0,
            outline,
        })
    }

    fn add(&mut self, old: Old, is_good: bool, out: &mut Output<'_>) -> Result<()> {
        if !is_good {
            self.damaged.push(old);
            return Ok(());
        }
        if self.model.is_none()
            && let Some(header) = self.frame_header(&old.data)
        {
            let number = sample_number(&header, &self.outline.timing);
            self.model = Some((old.data.clone(), old.start.saturating_sub(number)));
        }
        let missing = old.start.saturating_sub(self.expected);
        if !self.damaged.is_empty() || missing > 0 {
            self.end_run(Some(&old), out)?;
        } else if let Some(offset) = self.lost {
            let is_start = !self.has_sound && self.outline.first > 0;
            let kind = if is_start {
                ChangeKind::Removed
            } else {
                ChangeKind::ForeignBytesRemoved
            };
            self.changes.push(Change::new(kind, Some(offset)));
        }
        self.lost = None;
        self.expected = old.end;
        self.has_sound = true;
        self.write_packet(&old.data, out)?;
        self.writer.trim(old.trim);
        Ok(())
    }

    /// Adds frames of FLAC from damaged pages, whose numbers tell where they belong.
    fn add_rescued(&mut self, frames: Vec<(u64, Vec<u8>)>, out: &mut Output<'_>) -> Result<()> {
        let Some(origin) = self.model.as_ref().map(|&(_, origin)| origin) else {
            return Ok(());
        };
        let lost = self.lost;
        let mut is_told = false;
        for (offset, data) in frames {
            let Some(header) = self.frame_header(&data) else {
                continue;
            };
            let start = origin.saturating_add(sample_number(&header, &self.outline.timing));
            let missing = start.saturating_sub(self.expected);
            if !(0..=self.silence_left).contains(&missing) || !self.can_decode(&data, offset) {
                continue;
            }
            self.lost = lost.filter(|_| missing > 0);
            is_told |= missing > 0;
            let old = Old {
                data,
                offset,
                start,
                end: start.saturating_add(header.block_size.into()),
                trim: 0,
            };
            self.add(old, true, out)?;
        }
        self.lost = lost.filter(|_| !is_told);
        Ok(())
    }

    fn can_decode(&mut self, frame: &[u8], offset: u64) -> bool {
        let packet = Packet {
            track: 0,
            offset,
            time: None,
            duration: None,
            trim: Trim::default(),
            new_track: None,
            data: frame.into(),
        };
        let decoded = self
            .decoder
            .as_mut()
            .map(|decoder| decoder.verify(&packet, &mut AudioBuffer::default()));
        decoded.is_some_and(|decoded| decoded.is_ok())
    }

    /// Writes what takes the place of damaged and lost packets in front of `next`, or at the end.
    fn end_run(&mut self, next: Option<&Old>, out: &mut Output<'_>) -> Result<()> {
        let damaged = std::mem::take(&mut self.damaged);
        let start = self.expected;
        let end = next.map_or_else(|| damaged.last().map_or(start, |old| old.end), |next| next.start);
        let samples = end.saturating_sub(start).max(0);
        let is_dropped = match next {
            Some(_) => !self.has_sound && self.options.trim_start,
            None => self.options.trim_end,
        };
        let kind = match self.options.damaged_sound {
            _ if is_dropped => ChangeKind::Removed,
            DamagedSound::Remove => ChangeKind::Removed,
            _ if samples > self.silence_left => ChangeKind::Removed,
            DamagedSound::Silence => ChangeKind::Silenced,
            DamagedSound::Keep => ChangeKind::Kept,
        };
        let first = damaged.first().map(|old| old.offset);
        let offset = self.lost.into_iter().chain(first).min();
        let time = |samples: i64| samples_to_time(u64::try_from(samples).unwrap_or(0), self.outline.track.sample_rate);
        self.changes.push(Change {
            time: Some(time(start.saturating_add(self.outline.base))),
            duration: Some(time(samples)),
            ..Change::new(kind, offset)
        });
        if kind == ChangeKind::Removed {
            if let Some(next) = next.filter(|_| !self.has_sound) {
                // The new file begins later, and its first packet gives no sound of its own.
                self.position = next.end.saturating_sub(self.duration_behind(&next.data));
            }
            return Ok(());
        }
        self.silence_left -= samples;
        self.drift = self.position.saturating_sub(self.expected);
        for old in &damaged {
            if kind == ChangeKind::Kept {
                self.fill(Some(old), old.start, out)?;
                self.write_packet(&old.data, out)?;
            } else if let Some(packet) = self.silence_like(old) {
                self.fill(Some(old), old.start, out)?;
                self.write_packet(&packet, out)?;
            }
            self.writer.trim(old.trim);
        }
        if let Some(next) = next {
            self.fill(Some(next), next.start, out)?;
        }
        Ok(())
    }

    /// Samples of a packet that comes next in the new file.
    fn duration_behind(&self, packet: &[u8]) -> i64 {
        i64::from(self.timing.clone().duration(packet).unwrap_or(0))
    }

    fn frame_header(&self, packet: &[u8]) -> Option<FrameHeader> {
        let is_flac = matches!(self.outline.timing, Timing::Flac { .. });
        FrameHeader::parse(packet).filter(|_| is_flac)
    }

    /// A silent packet of the same length.
    fn silence_like(&self, old: &Old) -> Option<Vec<u8>> {
        match &self.outline.timing {
            Timing::Vorbis { modes, .. } => {
                let block = modes.block(&old.data)?;
                let before = self.last_block.unwrap_or(block);
                modes.silence(block, [before, block], self.outline.track.channels.count())
            }
            Timing::Flac { .. } => {
                let header = self.frame_header(&old.data)?;
                self.silent_frame(old.start.saturating_add(self.drift), header.block_size)
            }
            Timing::Opus { streams, .. } => opus::empty(&old.data, *streams),
            Timing::Speex { .. } => self.empty_speex(),
        }
    }

    fn empty_speex(&self) -> Option<Vec<u8>> {
        let head = Head::parse(&self.outline.track.codec_config).ok()?;
        Some(head.empty_packet())
    }

    fn silent_frame(&self, position: i64, len: u16) -> Option<Vec<u8>> {
        let (model, origin) = self.model.as_ref()?;
        let header = FrameHeader::parse(model)?;
        let format = StreamInfo::parse(&self.outline.track.codec_config, 0).ok()?.format;
        let bits = header.format(Some(format))?.bits;
        let number = number_at(&header, &self.outline.timing, position.saturating_sub(*origin));
        let mut frame = Vec::new();
        silence(model, &header, bits, number, len, &mut frame);
        Some(frame)
    }

    /// Writes silence up to the place where `next` begins in the old file.
    fn fill(&mut self, next: Option<&Old>, target: i64, out: &mut Output<'_>) -> Result<()> {
        let mut packets = Vec::new();
        let target = target.saturating_add(self.drift);
        match &self.outline.timing {
            Timing::Vorbis { modes, .. } => {
                let (Some(last), Some(next)) = (self.last_block, next) else {
                    return Ok(());
                };
                let Some(block) = modes.block(&next.data) else {
                    return Ok(());
                };
                // Two blocks that follow each other give a quarter of both.
                let ends = i64::from(last) / 4 + i64::from(block) / 4;
                let end = next.end.saturating_add(self.drift);
                let mut missing = end.saturating_sub(self.position).saturating_sub(ends);
                let channels = self.outline.track.channels.count();
                let shortest = modes.shortest_block();
                let mut before = last;
                for size in [modes.longest_block(), shortest] {
                    let half = i64::from(size) / 2;
                    while missing >= half {
                        let behind = if missing - half >= half { size } else { block };
                        let Some(packet) = modes.silence(size, [before, behind], channels) else {
                            break;
                        };
                        packets.push(packet);
                        before = size;
                        missing -= half;
                    }
                }
                // Only in front of a last packet that is cut.
                if missing > 0
                    && let Some(packet) = modes.silence(shortest, [before, block], channels)
                {
                    packets.push(packet);
                    self.excess = i64::from(shortest) / 2 - missing;
                }
            }
            Timing::Flac { max_block } => {
                let mut position = self.position;
                while position < target {
                    let len = (target - position).min(i64::from(*max_block).max(1)) as u16;
                    let Some(packet) = self.silent_frame(position, len) else {
                        break;
                    };
                    packets.push(packet);
                    position += i64::from(len);
                }
            }
            Timing::Opus { streams, .. } => {
                // Every packet of a stream may have another length.
                let mut position = self.position;
                while let Some(packet) = next.and_then(|next| opus::empty(&next.data, *streams)) {
                    let len = i64::from(opus::duration(&packet).unwrap_or(0));
                    if len == 0 || position.saturating_add(len) > target {
                        break;
                    }
                    packets.push(packet);
                    position += len;
                }
            }
            Timing::Speex { packet: len } => {
                let len = i64::from(*len).max(1);
                let mut position = self.position;
                while let Some(packet) = self.empty_speex().filter(|_| position.saturating_add(len) <= target) {
                    packets.push(packet);
                    position += len;
                }
            }
        }
        for part in packets.chunks(PACKETS_OF_SILENCE) {
            for packet in part {
                self.write_packet(packet, out)?;
            }
            self.writer.write(out, false)?;
        }
        Ok(())
    }

    fn write_packet(&mut self, packet: &[u8], out: &mut Output<'_>) -> Result<()> {
        let duration = i64::from(self.timing.duration(packet).unwrap_or(0));
        let end = self.position.saturating_add(duration);
        if let Timing::Vorbis { last, .. } = &self.timing {
            self.last_block = *last;
        }
        if let (Some(header), Some((_, origin))) = (self.frame_header(packet), &self.model) {
            let number = number_at(&header, &self.outline.timing, self.position.saturating_sub(*origin));
            let mut frame = Vec::with_capacity(packet.len() + 8);
            renumber(packet, &header, number, &mut frame);
            self.writer.add(out, &frame, end)?;
        } else {
            self.writer.add(out, packet, end)?;
        }
        self.position = end;
        Ok(())
    }

    /// Returns whether the link has any sound.
    fn finish(mut self, out: &mut Output<'_>) -> Result<bool> {
        if !self.damaged.is_empty() {
            self.end_run(None, out)?;
        } else if let Some(offset) = self.lost {
            self.changes
                .push(Change::new(ChangeKind::ForeignBytesRemoved, Some(offset)));
        }
        self.writer.trim(self.excess);
        self.writer.write(out, true)?;
        Ok(self.has_sound)
    }
}

/// The first sample of a frame, whichever way it is numbered.
fn sample_number(header: &FrameHeader, timing: &Timing) -> i64 {
    let unit = match timing {
        Timing::Flac { max_block } if !header.counts_samples => u64::from(*max_block),
        _ => 1,
    };
    i64::try_from(header.number.saturating_mul(unit)).unwrap_or(i64::MAX)
}

/// The number of a frame that begins with a sample.
fn number_at(header: &FrameHeader, timing: &Timing, sample: i64) -> u64 {
    let sample = u64::try_from(sample).unwrap_or(0);
    match timing {
        Timing::Flac { max_block } if !header.counts_samples => sample / u64::from((*max_block).max(1)),
        _ => sample,
    }
}
