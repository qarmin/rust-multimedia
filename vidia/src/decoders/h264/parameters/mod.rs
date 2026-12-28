//! Parameter sets and what is kept of them.

pub(crate) mod groups;
pub(crate) mod picture_set;
pub(crate) mod scaling;
pub(crate) mod sequence;

use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

use self::{
    picture_set::{PictureSet, numbers},
    sequence::Sequence,
};
use crate::decoders::h264::fault::{Fault, Result};

const MISSING_SET: Fault = Fault::Invalid("H.264 slice: its parameter sets are missing");

/// A set refers to others that may come later or change, so it is read when a slice needs it.
struct StoredSet {
    payload: Vec<u8>,
    sequence: u32,
    parsed: Option<Result<Arc<PictureSet>>>,
}

#[derive(Default)]
pub(crate) struct ParameterSets {
    sequences: BTreeMap<u32, Result<Arc<Sequence>>>,
    pictures: BTreeMap<u32, StoredSet>,
    /// Numbers of sequences that further layers or views have too.
    subsets: BTreeSet<u32>,
}

impl ParameterSets {
    pub(crate) fn add_sequence(&mut self, payload: &[u8]) -> Result<Arc<Sequence>> {
        let sequence = Sequence::parse(payload).map(Arc::new);
        let id = match &sequence {
            Ok(sequence) => sequence.id,
            // a set that cannot be used must not leave an older one in its place
            Err(Fault::Unsupported(_)) => sequence_number(payload)?,
            Err(fault) => return Err(*fault),
        };
        let is_same = self.sequences.get(&id).is_some_and(|known| *known == sequence);
        if !is_same {
            self.sequences.insert(id, sequence.clone());
            for set in self.pictures.values_mut().filter(|set| set.sequence == id) {
                set.parsed = None;
            }
        }
        sequence
    }

    pub(crate) fn add_subset(&mut self, payload: &[u8]) {
        self.subsets.extend(sequence_number(payload));
    }

    pub(crate) fn add_picture_set(&mut self, payload: &[u8]) -> Result<()> {
        let (id, sequence) = numbers(payload)?;
        if self.pictures.get(&id).is_some_and(|known| known.payload == payload) {
            return Ok(());
        }
        let set = StoredSet {
            payload: payload.to_vec(),
            sequence,
            parsed: None,
        };
        self.pictures.insert(id, set);
        match self.picture_set(id) {
            Ok(_) | Err(MISSING_SET) => Ok(()),
            // it may be meant for slices of another layer or view, which are not decoded
            Err(_) if self.subsets.contains(&sequence) => Ok(()),
            Err(fault) => Err(fault),
        }
    }

    pub(crate) fn picture_set(&mut self, id: u32) -> Result<Arc<PictureSet>> {
        let set = self.pictures.get_mut(&id).ok_or(MISSING_SET)?;
        if let Some(parsed) = &set.parsed {
            return parsed.clone();
        }
        let sequence = self.sequences.get(&set.sequence).ok_or(MISSING_SET)?.clone()?;
        let parsed = PictureSet::parse(&set.payload, &sequence).map(Arc::new);
        set.parsed = Some(parsed.clone());
        parsed
    }
}

/// `seq_parameter_set_id` of a sequence parameter set.
pub(crate) fn sequence_number(payload: &[u8]) -> Result<u32> {
    const BYTES_BEFORE: usize = 3;
    crate::decoders::h264::bits::Fields::new(payload.get(BYTES_BEFORE..).unwrap_or_default()).unsigned()
}
