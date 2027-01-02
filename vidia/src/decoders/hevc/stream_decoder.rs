//! From NAL units to pictures: parameter sets, the order of pictures, and where one ends, ITU-T H.265 clauses 8.1.3 and
//! 8.3.1.

use std::sync::Arc;

use crate::decoders::{
    common::{Shade, StandIn, accelerated, limits::Limits, media::Frame},
    hevc::{
        fault::{Fault, Outcome, ensure},
        output::{PictureLinks, Stage},
        picture_set::PictureSet,
        planner::{Planned, RawSegment},
        sequence::Sequence,
        sequence_decoder::{self, PictureStart, SegmentData, SequenceDecoder},
        slice_header::{Segment, SliceHeader, SliceStart},
        stand_in::{DamagedSlice, Demand, Moment, demand, stand_in},
        unit::{Fields, UnitHeader, kind, part_ends, payload, payload_and_preventions},
    },
};

const SEQUENCE_SETS: usize = 16;
const PICTURE_SETS: usize = 64;

/// A parameter set with the bytes it came from.
struct StoredSet<T> {
    bytes: Vec<u8>,
    /// `Err` when it needs something that this decoder lacks.
    set: Outcome<Arc<T>>,
}

/// Stores a set unless the same one is there already, so that it keeps its identity.
fn store<T>(place: &mut Option<StoredSet<T>>, bytes: Vec<u8>, set: Outcome<T>) {
    if place.as_ref().is_none_or(|known| known.bytes != bytes) {
        *place = Some(StoredSet {
            bytes,
            set: set.map(Arc::new),
        });
    }
}

fn find<T>(sets: &[Option<StoredSet<T>>], id: u32) -> Outcome<Arc<T>> {
    let stored = sets.get(id as usize).and_then(Option::as_ref);
    let stored = stored.ok_or(Fault::Invalid("HEVC slice without its parameter set"))?;
    stored.set.as_ref().map(Arc::clone).map_err(|&fault| fault)
}

pub struct StreamDecoder {
    max_pixels: u64,
    sequence_sets: [Option<StoredSet<Sequence>>; SEQUENCE_SETS],
    picture_sets: [Option<StoredSet<PictureSet>>; PICTURE_SETS],
    stage: Stage,
    pictures: Option<(Arc<Sequence>, Box<dyn SequenceDecoder>)>,
    current: Option<CurrentPicture>,
    /// The next picture is the first one, or the first behind the end of a sequence.
    is_start: bool,
    /// Leading pictures of the last random access picture refer to pictures that are not there.
    skips_leading: bool,
    /// Picture order count of the last picture in the lowest temporal layer that others may refer to.
    previous_order: i32,
    /// See [`may_part`](Self::may_part), for the picture that began last.
    may_part: bool,
    pts: Option<i64>,
    /// Nobody needs the samples of the pictures that come now.
    leaves_out: bool,
    /// Which of the slices that come now are filled.
    shaded: Option<(Shade, Vec<usize>)>,
    /// Slices since that was set.
    slices: usize,
}

/// What tells slices of the next picture from those of this one.
struct CurrentPicture {
    set: Arc<PictureSet>,
    order_lsb: u32,
    /// Of its last slice.
    last_address: usize,
}

impl StreamDecoder {
    pub fn new(limits: &Limits) -> Self {
        Self {
            max_pixels: limits.max_pixels,
            sequence_sets: [const { None }; SEQUENCE_SETS],
            picture_sets: [const { None }; PICTURE_SETS],
            stage: Stage::new(1),
            pictures: None,
            current: None,
            is_start: true,
            skips_leading: false,
            previous_order: 0,
            may_part: true,
            pts: None,
            leaves_out: false,
            shaded: None,
            slices: 0,
        }
    }

    pub fn set_threads(&mut self, threads: usize) {
        self.stage.set_threads(threads);
    }

    /// Time of the pictures in the units that follow.
    pub const fn set_pts(&mut self, pts: Option<i64>) {
        self.pts = pts;
    }

    /// From now on pictures are only followed, but neither decoded nor shown.
    pub const fn leave_out(&mut self, is_unneeded: bool) {
        self.leaves_out = is_unneeded;
    }

    /// See [`VideoDecoder::shade_next`](crate::decoders::common::VideoDecoder::shade_next).
    pub fn shade(&mut self, shaded: Option<(Shade, Vec<usize>)>) {
        self.shaded = shaded;
        self.slices = 0;
    }

    /// See [`VideoDecoder::stand_in`](crate::decoders::common::VideoDecoder::stand_in); the picture of these units has to be the last
    /// one that was checked.
    pub fn stand_in<'a>(&'a self, units: impl Iterator<Item = (u64, &'a [u8])>) -> Option<(Vec<Vec<u8>>, StandIn)> {
        stand_in(&self.slices(units))
    }

    /// Those of these units that can be read.
    fn slices<'a>(&'a self, units: impl Iterator<Item = (u64, &'a [u8])>) -> Vec<DamagedSlice<'a>> {
        let read = |(offset, unit): (u64, &'a [u8])| {
            let header = UnitHeader::parse(unit).filter(|header| header.layer == 0 && header.is_slice())?;
            let payload = payload(unit);
            let start = SliceStart::parse(&payload, header).ok()?;
            let set = find(&self.picture_sets, start.picture_set).ok()?;
            let sequence = find(&self.sequence_sets, set.sequence).ok()?;
            let segment = Segment::parse(&payload, header, &sequence, &set).ok()?;
            Some(DamagedSlice {
                unit,
                header,
                payload,
                segment,
                sequence,
                set,
                trace: self.stage.traces().iter().find(|trace| trace.offset == offset),
            })
        };
        units.filter_map(read).collect()
    }

    /// See [`VideoDecoder::references`](crate::decoders::common::VideoDecoder::references). Units that have other references are told with
    /// their number.
    pub fn demand<'a>(&'a self, units: &[(u64, &'a [u8])], pts: Option<i64>) -> (Demand, Vec<(usize, Vec<u8>)>) {
        let slices = self.slices(units.iter().copied());
        let first = slices
            .iter()
            .find_map(|slice| Some((slice, slice.segment.header.as_ref()?)));
        // nothing of it can be read
        let Some((slice, header)) = first else {
            return (Demand::Unmet, Vec::new());
        };
        let unit = slice.header;
        let is_restart = unit.is_random_access() && (self.is_start || unit.is_idr() || unit.is_bla());
        if is_restart || unit.is_skipped_leading() && self.skips_leading && !self.is_start {
            return (Demand::Met, Vec::new());
        }
        let known = self
            .pictures
            .as_ref()
            .map_or(Vec::new(), |(_, pictures)| pictures.candidates());
        let moment = Moment {
            order: next_order(self.previous_order, header.order_lsb, slice.sequence.log2_order_modulus),
            pts,
            is_random_access: unit.is_random_access(),
        };
        let demand = demand(&slices, &known, moment);
        let Demand::With(references) = &demand else {
            return (demand, Vec::new());
        };
        let place = |slice: &DamagedSlice<'_>| units.iter().position(|(_, unit)| std::ptr::eq(*unit, slice.unit));
        let changed = slices
            .iter()
            .filter_map(|slice| Some((place(slice)?, slice.with_references(references))));
        let changed = changed.collect();
        (demand, changed)
    }

    pub const fn leave_out_samples(&mut self) {
        self.stage.only_checks = true;
    }

    /// Leaves out the filter that hides the edges of blocks.
    pub const fn leave_edges(&mut self) {
        self.stage.leaves_edges = true;
    }

    /// Slices end behind so many rows of tree blocks, with the error of data behind the end of the picture.
    pub const fn read_rows(&mut self, most: usize) {
        self.stage.most_rows = most;
    }

    /// References of the pictures since these were asked for the last time.
    pub fn take_links(&mut self) -> Vec<PictureLinks> {
        self.stage.take_links()
    }

    /// Numbers of the pictures that later ones may refer to.
    pub fn references(&self) -> Vec<u64> {
        let pictures = self.pictures.as_ref();
        pictures.map_or(Vec::new(), |(_, pictures)| pictures.references())
    }

    /// Whether the last picture can be the first one of another decoder without a change to what is shown. Earlier pictures
    /// may never be shown because of it, and a decoder that begins with a clean random access picture skips the leading
    /// ones, which come later and are only ruled out where no picture changes its place.
    pub const fn may_part(&self) -> bool {
        self.may_part
    }

    /// From now on pictures are only collected for [`take_planned`](Self::take_planned).
    pub fn plan_only(&mut self) {
        self.stage.plan_only();
    }

    pub fn take_planned(&mut self) -> Vec<Planned> {
        self.stage.take_planned()
    }

    pub fn next_on_surface(&mut self) -> Option<accelerated::ShownPicture> {
        self.stage.next_on_surface()
    }

    /// Numbers of the pictures that are referred to or shown later.
    pub fn held(&self) -> Vec<u64> {
        let pictures = self.pictures.as_ref();
        pictures.map_or(Vec::new(), |(_, pictures)| pictures.held())
    }

    pub fn decode(&mut self, unit: &[u8], offset: u64) -> Outcome<()> {
        let header = UnitHeader::parse(unit).ok_or(Fault::Invalid("NAL unit header"))?;
        if header.layer > 0 {
            return Ok(());
        }
        match header.kind {
            kind::VPS => check_video_set(&payload(unit)),
            kind::SPS => self.add_sequence_set(payload(unit)),
            kind::PPS => self.add_picture_set(payload(unit)),
            kind::END_OF_SEQUENCE | kind::END_OF_STREAM => {
                self.finish_picture();
                self.is_start = true;
                Ok(())
            }
            ..=kind::RASL_R | kind::BLA_W_LP..=kind::CRA => self.decode_segment(header, unit, offset),
            _ => Ok(()),
        }
    }

    fn add_sequence_set(&mut self, bytes: Vec<u8>) -> Outcome<()> {
        let max_pixels = self.max_pixels;
        let set = Sequence::parse(&bytes).and_then(|set| {
            let pixels = u64::from(set.width) * u64::from(set.height);
            let is_allowed = pixels <= max_pixels;
            if is_allowed {
                Ok(set)
            } else {
                Err(Fault::Unsupported("above the limits: picture size"))
            }
        });
        match set {
            Ok(set) => {
                let place = &mut self.sequence_sets[set.id as usize];
                store(place, bytes, Ok(set));
                Ok(())
            }
            Err(fault) => {
                // whatever its number is, pictures cannot rely on the other ones any more
                if matches!(fault, Fault::Unsupported(_)) {
                    for place in &mut self.sequence_sets {
                        store(place, bytes.clone(), Err(fault));
                    }
                }
                Err(fault)
            }
        }
    }

    fn add_picture_set(&mut self, bytes: Vec<u8>) -> Outcome<()> {
        let set = PictureSet::parse(&bytes)?;
        let place = &mut self.picture_sets[set.id as usize];
        store(place, bytes, Ok(set));
        Ok(())
    }

    fn decode_segment(&mut self, unit: UnitHeader, bytes: &[u8], offset: u64) -> Outcome<()> {
        let (payload, preventions) = payload_and_preventions(bytes);
        let start = SliceStart::parse(&payload, unit)?;
        if start.is_first {
            self.finish_picture();
        }
        let set = find(&self.picture_sets, start.picture_set)?;
        let sequence = find(&self.sequence_sets, set.sequence)?;
        let segment = Segment::parse(&payload, unit, &sequence, &set)?;
        if let (Some(current), Some(header)) = (&mut self.current, &segment.header) {
            if current.order_lsb == header.order_lsb {
                current.last_address = segment.address;
            } else if segment.address > current.last_address {
                return Err(Fault::Invalid("HEVC slice of another picture"));
            } else {
                // the first slice of the next picture is lost
                self.finish_picture();
            }
        }
        if self.current.is_none() {
            if unit.is_skipped_leading() && self.skips_leading && !self.is_start {
                return Ok(());
            }
            let header = segment.header.as_ref();
            let header = header.ok_or(Fault::Invalid("HEVC slice segment without the one before"))?;
            self.start_picture(unit, (start, segment.address), header, &sequence, &set)?;
        }
        let is_same_set = self
            .current
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(&current.set, &set));
        ensure(is_same_set, "HEVC slices with different parameters")?;
        let shaded = self.shaded.as_ref().filter(|(_, slices)| slices.contains(&self.slices));
        let shade = shaded.map(|&(shade, _)| shade);
        self.slices += 1;
        let raw = self.stage.is_planning().then(|| RawSegment {
            unit: bytes.to_vec(),
            header_preventions: preventions.partition_point(|&place| place < segment.data),
            entry_points: segment.part_lengths.len(),
        });
        let Some((_, pictures)) = &mut self.pictures else {
            return Ok(());
        };
        pictures.add_segment(SegmentData {
            header: segment.header,
            address: segment.address,
            payload,
            data: segment.data,
            part_ends: part_ends(segment.data, &segment.part_lengths, &preventions),
            offset,
            shade,
            raw,
        })
    }

    fn start_picture(
        &mut self,
        unit: UnitHeader,
        (start, address): (SliceStart, usize),
        header: &SliceHeader,
        sequence: &Arc<Sequence>,
        set: &Arc<PictureSet>,
    ) -> Outcome<()> {
        let is_first = self.pictures.is_none();
        let is_random_access = unit.is_random_access();
        let is_restart = self.is_start || unit.is_idr() || unit.is_bla();
        if is_random_access {
            self.skips_leading = is_restart;
        }
        let order = if is_restart {
            header.order_lsb as i32
        } else {
            next_order(self.previous_order, header.order_lsb, sequence.log2_order_modulus)
        };
        // clause C.5.2.2
        let drops_earlier =
            is_restart && !is_first && (unit.kind == kind::CRA || is_random_access && start.discards_earlier);
        let has_no_leading = unit.kind != kind::CRA || sequence.buffering.reordered == 0;
        self.may_part = is_first || is_random_access && !drops_earlier && has_no_leading;
        let is_known = self
            .pictures
            .as_ref()
            .is_some_and(|(known, _)| Arc::ptr_eq(known, sequence));
        if !is_known {
            if let Some((_, mut earlier)) = self.pictures.take()
                && !drops_earlier
            {
                earlier.finish(&mut self.stage);
            }
            self.pictures = Some((Arc::clone(sequence), sequence_decoder::new(sequence)));
        }
        let Some((_, pictures)) = &mut self.pictures else {
            return Ok(());
        };
        let start = PictureStart {
            order,
            is_restart,
            drops_earlier,
            is_shown: header.is_shown,
            pts: self.pts,
            is_left_out: self.leaves_out,
        };
        pictures.start_picture(&start, set, header, &mut self.stage)?;
        self.is_start = false;
        if unit.temporal_layer == 0 && !unit.is_leading() && !unit.is_sublayer_non_reference() {
            self.previous_order = order;
        }
        self.current = Some(CurrentPicture {
            set: Arc::clone(set),
            order_lsb: header.order_lsb,
            last_address: address,
        });
        Ok(())
    }

    pub fn finish_picture(&mut self) {
        if self.current.take().is_some()
            && let Some((_, pictures)) = &mut self.pictures
        {
            pictures.finish_picture(&mut self.stage);
        }
    }

    /// Ends the stream, all pictures come out.
    pub fn flush(&mut self) {
        self.current = None;
        if let Some((_, pictures)) = &mut self.pictures {
            pictures.finish(&mut self.stage);
        }
        self.stage.finish();
        self.is_start = true;
    }

    pub fn next_frame(&mut self) -> Option<Frame> {
        if self.stage.only_checks {
            return None;
        }
        self.stage.next_frame()
    }

    pub fn skip_frame(&mut self) -> bool {
        self.stage.skip_frame()
    }

    /// Faults of pictures whose decoding came to its end, with the places of their units.
    pub fn take_faults(&mut self) -> Vec<(Fault, u64)> {
        self.stage.take_faults()
    }
}

/// The picture order count with these lower bits that is closest to the one before, clause 8.3.1.
pub const fn next_order(previous: i32, lsb: u32, log2_modulus: u32) -> i32 {
    let modulus = 1 << log2_modulus;
    let previous_lsb = previous & (modulus - 1);
    let lsb = lsb as i32;
    let base = previous.wrapping_sub(previous_lsb);
    let base = if lsb < previous_lsb && previous_lsb - lsb >= modulus / 2 {
        base.wrapping_add(modulus)
    } else if lsb > previous_lsb && lsb - previous_lsb > modulus / 2 {
        base.wrapping_sub(modulus)
    } else {
        base
    };
    base.wrapping_add(lsb)
}

/// Clause 7.3.2.1. Nothing in it is needed, but the start with its constant bits can tell of damage.
fn check_video_set(payload: &[u8]) -> Outcome<()> {
    const RESERVED: u32 = 0xFFFF;
    let mut fields = Fields::new(payload);
    fields.skip(4 + 2 + 6);
    let layers = fields.bits(3);
    fields.skip(1);
    ensure(layers < 7 && fields.bits(16) == RESERVED, "HEVC video parameter set")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn orders_go_on_across_the_modulus() {
        assert_eq!(next_order(14, 1, 4), 17);
        assert_eq!(next_order(17, 15, 4), 15);
        assert_eq!(next_order(16, 8, 4), 24);
        assert_eq!(next_order(0, 9, 4), -7);
        assert_eq!(next_order(-7, 0, 4), 0);
    }
}
