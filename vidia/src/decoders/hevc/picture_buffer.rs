//! Decoded pictures that wait for their turn to be shown or that others refer to, ITU-T H.265 clauses 8.3.2 and C.5.2.

use std::sync::Arc;

use crate::decoders::hevc::{
    format::{Format, Sample},
    output::{Shown, ShownPicture},
    picture::{LOG2_STORED_MOTION, ListEntry, OWN_SLOT, Output, PlaneSize, Reference, StoredMotion},
    picture_decoder::Report,
    planner::StoredFrame,
    sequence::{Buffering, MAX_STORED_PICTURES, Sequence},
    shared::{RowsWriter, SharedRows},
    slice_header::{LongTerm, SliceHeader},
};

/// Rows start at multiples of this.
const STRIDE_STEP: usize = 64;

struct Stored<F: Format> {
    picture: Arc<Reference<F>>,
    report: Arc<Report>,
    number: u64,
    slot: u8,
    is_reference: bool,
    is_long_term: bool,
    is_awaited: bool,
    /// Pictures decoded since this one that are shown earlier.
    latency: u32,
    pts: Option<i64>,
    is_left_out: bool,
}

/// A picture that later ones may refer to, as headers know it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KnownPicture {
    /// Picture order count.
    pub order: i32,
    pub pts: Option<i64>,
    pub is_long_term: bool,
}

/// References of a picture in the three groups that lists are made of.
pub struct References<F: Format> {
    pub before: Vec<Candidate<F>>,
    pub after: Vec<Candidate<F>>,
    pub long_term: Vec<Candidate<F>>,
    pub current: Option<Candidate<F>>,
}

#[derive(Clone)]
pub struct Candidate<F: Format> {
    picture: Arc<Reference<F>>,
    is_long_term: bool,
    is_current: bool,
    slot: u8,
    /// `None` for the picture in decoding, and where there is none at all.
    pub number: Option<u64>,
    /// Another picture stands in for the one that is missing.
    pub is_missing: bool,
}

impl<F: Format> Candidate<F> {
    /// The picture in decoding as its own reference.
    pub const fn current(picture: Arc<Reference<F>>) -> Self {
        Self {
            picture,
            is_long_term: true,
            is_current: true,
            slot: OWN_SLOT,
            number: None,
            is_missing: false,
        }
    }

    /// For hardware, which has no copy of a picture under another order.
    pub fn stored_frame(&self) -> Option<StoredFrame> {
        Some(StoredFrame {
            surface: self.number? as u32,
            order: self.picture.order,
            is_long_term: self.is_long_term,
        })
    }

    pub fn entry(&self) -> ListEntry<F> {
        ListEntry {
            picture: Arc::clone(&self.picture),
            is_long_term: self.is_long_term,
            is_current: self.is_current,
            slot: self.slot,
        }
    }
}

/// The picture in decoding, as the buffer will know it.
pub struct NewPicture<F: Format> {
    pub picture: Arc<Reference<F>>,
    pub report: Arc<Report>,
    pub number: u64,
    pub is_shown: bool,
    pub pts: Option<i64>,
    /// Nobody needs its samples, so that it has none.
    pub is_left_out: bool,
}

pub struct PictureBuffer<F: Format> {
    sequence: Arc<Sequence>,
    stored: Vec<Stored<F>>,
    /// Pictures whose memory can be used again when nobody reads them any more.
    spare: Vec<Arc<Reference<F>>>,
    /// Whether pictures from now on get memory for samples, which those that are only checked do not need.
    pub has_samples: bool,
}

impl<F: Format> PictureBuffer<F> {
    pub const fn new(sequence: Arc<Sequence>) -> Self {
        Self {
            sequence,
            stored: Vec::new(),
            spare: Vec::new(),
            has_samples: true,
        }
    }

    /// Memory for a picture, and the picture as others will refer to it.
    pub fn allocate(&mut self, order: i32) -> (Output<F>, Arc<Reference<F>>) {
        let spare = self.take_spare();
        let output = spare.unwrap_or_else(|| self.new_output());
        let picture = Reference {
            planes: output.planes.each_ref().map(RowsWriter::reader),
            motion: output.motion.reader(),
            order,
        };
        (output, Arc::new(picture))
    }

    fn take_spare(&mut self) -> Option<Output<F>> {
        let has_samples = self.has_samples;
        let is_free = |picture: &Arc<Reference<F>>| {
            (picture.planes[0].count() > 0) == has_samples
                && Arc::strong_count(picture) == 1
                && picture.planes.iter().all(|plane| Arc::strong_count(plane) == 1)
                && Arc::strong_count(&picture.motion) == 1
        };
        let place = self.spare.iter().position(is_free)?;
        let Reference { planes, motion, .. } = Arc::into_inner(self.spare.swap_remove(place))?;
        let [luma, cb, cr] = planes.map(RowsWriter::reuse);
        Some(Output {
            planes: [luma?, cb?, cr?],
            motion: RowsWriter::reuse(motion)?,
        })
    }

    fn new_output(&self) -> Output<F> {
        let planes = PlaneSize::all(&self.sequence);
        let places = |size: u32| (size as usize).div_ceil(1 << LOG2_STORED_MOTION);
        Output {
            planes: planes.map(|size| {
                let rows = if self.has_samples { size.height } else { 0 };
                SharedRows::<F::Sample>::allocate(size.width.next_multiple_of(STRIDE_STEP), rows)
            }),
            motion: SharedRows::<StoredMotion>::allocate(places(self.sequence.width), places(self.sequence.height)),
        }
    }

    /// Marks pictures as the current one demands it, and finds its references.
    pub fn find_references(&mut self, header: &SliceHeader, order: i32, is_left_out: bool) -> References<F> {
        let mut kept = vec![false; self.stored.len()];
        let mask = (1 << self.sequence.log2_order_modulus) - 1;
        let find_long_term = |entry: &LongTerm| {
            let (wanted, mask) = if entry.has_whole_order {
                (order.wrapping_add(entry.order), -1)
            } else {
                (entry.order, mask)
            };
            let found = self
                .stored
                .iter()
                .position(|picture| picture.is_reference && picture.picture.order & mask == wanted);
            (entry.is_used, wanted, found)
        };
        let long_term: Vec<_> = header.long_term.iter().map(find_long_term).collect();
        for place in long_term.iter().filter_map(|&(_, _, place)| place) {
            self.stored[place].is_long_term = true;
            kept[place] = true;
        }
        let mut find_short_term = |entry: &crate::decoders::hevc::reference_set::Entry| {
            let wanted = order.wrapping_add(entry.distance);
            let is_wanted =
                |picture: &Stored<F>| picture.is_reference && !picture.is_long_term && picture.picture.order == wanted;
            let place = self.stored.iter().position(is_wanted);
            if let Some(place) = place {
                kept[place] = true;
            }
            (entry.is_used, wanted, place)
        };
        let before: Vec<_> = header.references.before.iter().map(&mut find_short_term).collect();
        let after: Vec<_> = header.references.after.iter().map(&mut find_short_term).collect();

        let mut slots: Vec<u8> = self.stored.iter().map(|picture| picture.slot).collect();
        let mut candidates = |found: Vec<(bool, i32, Option<usize>)>, is_long_term: bool| -> Vec<Candidate<F>> {
            let used = found.into_iter().filter(|&(is_used, ..)| is_used);
            used.map(|(_, wanted, place)| {
                if let Some(place) = place {
                    let stored = &self.stored[place];
                    return Candidate {
                        picture: Arc::clone(&stored.picture),
                        is_long_term,
                        is_current: false,
                        slot: stored.slot,
                        number: Some(stored.number),
                        is_missing: false,
                    };
                }
                let slot = free_slot(&slots);
                slots.push(slot);
                let nearest = self.nearest(wanted, is_left_out);
                Candidate {
                    picture: self.stand_in(wanted, nearest.map(|stored| &*stored.picture)),
                    is_long_term,
                    is_current: false,
                    slot,
                    number: nearest.map(|stored| stored.number),
                    is_missing: true,
                }
            })
            .collect()
        };
        let references = References {
            before: candidates(before, false),
            after: candidates(after, false),
            long_term: candidates(long_term, true),
            current: None,
        };
        for (picture, is_kept) in self.stored.iter_mut().zip(kept) {
            picture.is_reference &= is_kept;
        }
        references
    }

    /// The nearest picture as one of this order, or a grey one.
    fn stand_in(&self, order: i32, nearest: Option<&Reference<F>>) -> Arc<Reference<F>> {
        if let Some(nearest) = nearest {
            return Arc::new(Reference {
                planes: nearest.planes.clone(),
                motion: Arc::clone(&nearest.motion),
                order,
            });
        }
        let mut output = self.new_output();
        let depths = self.sequence.depths;
        for (index, plane) in output.planes.iter_mut().enumerate() {
            let grey = 1 << (depths[usize::from(index > 0)] - 1);
            let rows = plane.count();
            plane.write(0..rows).fill(F::Sample::new(grey));
        }
        Arc::new(Reference {
            planes: output.planes.each_ref().map(RowsWriter::reader),
            motion: output.motion.reader(),
            order,
        })
    }

    /// The picture that is shown closest to this place. Those without samples only do for another one of that kind.
    fn nearest(&self, order: i32, is_left_out: bool) -> Option<&Stored<F>> {
        let distance = |stored: &&Stored<F>| stored.picture.order.abs_diff(order);
        let usable = self.stored.iter().filter(|stored| is_left_out || !stored.is_left_out);
        usable.min_by_key(distance)
    }

    /// What shows through where blocks of a picture are lost.
    pub fn substitute(&self, order: i32) -> Option<Arc<Reference<F>>> {
        self.nearest(order, false).map(|stored| Arc::clone(&stored.picture))
    }

    /// Those that the next picture may refer to.
    pub fn candidates(&self) -> Vec<KnownPicture> {
        let references = self.stored.iter().filter(|stored| stored.is_reference);
        let known = |stored: &Stored<F>| KnownPicture {
            order: stored.picture.order,
            pts: stored.pts,
            is_long_term: stored.is_long_term,
        };
        references.map(known).collect()
    }

    /// Numbers of the pictures that later ones may refer to.
    pub fn references(&self) -> impl Iterator<Item = u64> {
        let references = self.stored.iter().filter(|stored| stored.is_reference);
        references.map(|stored| stored.number)
    }

    /// Those that later pictures may refer to, for hardware.
    pub fn stored_frames(&self) -> Vec<StoredFrame> {
        let references = self.stored.iter().filter(|stored| stored.is_reference);
        let frame = |stored: &Stored<F>| StoredFrame {
            surface: stored.number as u32,
            order: stored.picture.order,
            is_long_term: stored.is_long_term,
        };
        references.map(frame).collect()
    }

    /// Numbers of the pictures that are referred to or shown later.
    pub fn held(&self) -> Vec<u64> {
        self.stored.iter().map(|stored| stored.number).collect()
    }

    /// Makes room before a picture is decoded, clause C.5.2.2.
    pub fn make_room(&mut self, has_two_versions: bool, mut show: impl FnMut(Box<dyn Shown>)) {
        self.remove_unused();
        let stored = self.sequence.buffering.stored - u32::from(has_two_versions);
        while self.has_to_show() || self.stored.len() >= stored as usize {
            if !self.show_next(&mut show) {
                break;
            }
        }
    }

    /// Takes the picture that was just decoded, clause C.5.2.3.
    pub fn insert(&mut self, new: NewPicture<F>, mut show: impl FnMut(Box<dyn Shown>)) {
        if new.is_shown {
            let order = new.picture.order;
            for stored in &mut self.stored {
                if stored.is_awaited && stored.picture.order > order {
                    stored.latency += 1;
                }
            }
        }
        let slots: Vec<u8> = self.stored.iter().map(|picture| picture.slot).collect();
        self.stored.push(Stored {
            picture: new.picture,
            report: new.report,
            number: new.number,
            slot: free_slot(&slots),
            is_reference: true,
            is_long_term: false,
            is_awaited: new.is_shown,
            latency: 0,
            pts: new.pts,
            is_left_out: new.is_left_out,
        });
        while self.has_to_show() && self.show_next(&mut show) {}
    }

    fn has_to_show(&self) -> bool {
        let Buffering { reordered, latency, .. } = self.sequence.buffering;
        let awaited = || self.stored.iter().filter(|picture| picture.is_awaited);
        awaited().count() > reordered as usize
            || latency.is_some_and(|latency| awaited().any(|picture| picture.latency >= latency))
    }

    /// Clause C.5.2.4
    fn show_next(&mut self, show: &mut impl FnMut(Box<dyn Shown>)) -> bool {
        let awaited = self.stored.iter_mut().filter(|picture| picture.is_awaited);
        let Some(next) = awaited.min_by_key(|picture| picture.picture.order) else {
            return false;
        };
        next.is_awaited = false;
        if next.is_left_out {
            self.remove_unused();
            return true;
        }
        show(Box::new(ShownPicture {
            number: next.number,
            picture: Arc::clone(&next.picture),
            sequence: Arc::clone(&self.sequence),
            report: Arc::clone(&next.report),
            pts: next.pts,
        }));
        self.remove_unused();
        true
    }

    /// Shows all pictures that wait for it and forgets all of them.
    pub fn clear(&mut self, mut show: impl FnMut(Box<dyn Shown>)) {
        while self.show_next(&mut show) {}
        self.discard();
    }

    /// Forgets all pictures, shown or not.
    pub fn discard(&mut self) {
        for picture in &mut self.stored {
            picture.is_awaited = false;
            picture.is_reference = false;
        }
        self.remove_unused();
    }

    fn remove_unused(&mut self) {
        for unused in self
            .stored
            .extract_if(.., |picture| !picture.is_awaited && !picture.is_reference)
        {
            self.spare.push(unused.picture);
        }
        let excess = self.spare.len().saturating_sub(MAX_STORED_PICTURES as usize);
        self.spare.drain(..excess);
    }
}

/// The lowest number that no picture has.
fn free_slot(slots: &[u8]) -> u8 {
    (0..OWN_SLOT).find(|slot| !slots.contains(slot)).unwrap_or(OWN_SLOT - 1)
}
