//! Parameter sets as they are in the stream, for drivers that read them themselves.

use std::{mem, sync::Arc};

use crate::{
    decoders::common::{
        accelerated::{PicturePlanner, Step},
        error::Result,
        media::Packet,
        nal::{Framing, NalUnits},
    },
    hw::{
        decoder::refused,
        packets::{h264_unit_type, hevc_unit_type},
    },
};

const START_CODE: &[u8] = &[0, 0, 1];
const LONG_START_CODE: &[u8] = &[0, 0, 0, 1];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Family {
    H264,
    Hevc,
}

impl Family {
    /// Types of the units that hold parameter sets, in the order in which they depend on each other.
    const fn kinds(self) -> &'static [u8] {
        match self {
            Self::H264 => &[7, 8],
            Self::Hevc => &[32, 33, 34],
        }
    }

    /// The type of the sets that the pictures of a sequence begin with.
    const fn sequence(self) -> u8 {
        match self {
            Self::H264 => 7,
            Self::Hevc => 33,
        }
    }

    fn kind(self, unit: &[u8]) -> Option<u8> {
        let kind = match self {
            Self::H264 => h264_unit_type(unit),
            Self::Hevc => hevc_unit_type(unit),
        };
        kind.filter(|kind| self.kinds().contains(kind))
    }

    fn framing(self, config: &[u8]) -> Framing {
        match self {
            Self::H264 => crate::decoders::h264::framing(config),
            Self::Hevc => crate::decoders::hevc::framing(config),
        }
    }

    /// The units of `avcC` or `hvcC`, as far as they are whole.
    fn units_of_record(self, record: &[u8]) -> Vec<&[u8]> {
        match self {
            Self::H264 => {
                const SEQUENCE_SETS: usize = 5;
                const SEQUENCE_COUNT: u8 = 0x1F;
                let mut units = Vec::new();
                let Some((&count, mut rest)) = record.get(SEQUENCE_SETS..).and_then(<[u8]>::split_first) else {
                    return units;
                };
                take_units(&mut rest, (count & SEQUENCE_COUNT).into(), &mut units);
                if let Some((&count, mut rest)) = rest.split_first() {
                    take_units(&mut rest, count.into(), &mut units);
                }
                units
            }
            Self::Hevc => {
                /// Where the lists of units begin, behind their number.
                const LISTS: usize = 23;
                let mut units = Vec::new();
                let mut rest = record.get(LISTS..).unwrap_or_default();
                while let Some((&[_, high, low], behind)) = rest.split_first_chunk() {
                    rest = behind;
                    take_units(&mut rest, u16::from_be_bytes([high, low]), &mut units);
                }
                units
            }
        }
    }
}

/// Takes so many units with lengths of two bytes, and everything when one is cut off.
fn take_units<'a>(data: &mut &'a [u8], count: u16, units: &mut Vec<&'a [u8]>) {
    for _ in 0..count {
        let rest = mem::take(data);
        let Some((length, rest)) = rest.split_first_chunk::<2>() else {
            return;
        };
        let Some((unit, rest)) = rest.split_at_checked(u16::from_be_bytes(*length).into()) else {
            return;
        };
        units.push(unit);
        *data = rest;
    }
}

/// The sets that count for a picture.
pub(crate) type SetsInUse = Arc<Vec<Vec<u8>>>;

struct Sets {
    family: Family,
    framing: Framing,
    known: SetsInUse,
}

impl Sets {
    fn new(family: Family, config: &[u8]) -> Result<Self> {
        let mut sets = Self {
            family,
            framing: family.framing(config),
            known: Arc::default(),
        };
        sets.configure(config)?;
        Ok(sets)
    }

    fn configure(&mut self, config: &[u8]) -> Result<()> {
        self.framing = self.family.framing(config);
        if config.starts_with(START_CODE) || config.starts_with(LONG_START_CODE) {
            self.follow(config, Framing::StartCodes)
        } else {
            self.add(&self.family.units_of_record(config))
        }
    }

    /// Notes the sets in front of a picture.
    fn follow(&mut self, data: &[u8], framing: Framing) -> Result<()> {
        let units = NalUnits::new(data, framing, 0).flatten();
        let units: Vec<&[u8]> = units.map(|(_, unit)| unit).collect();
        self.add(&units)
    }

    fn add(&mut self, units: &[&[u8]]) -> Result<()> {
        let family = self.family;
        let is_known = |unit: &[u8]| self.known.iter().any(|known| known == unit);
        let mut found: Vec<Vec<u8>> = Vec::new();
        for unit in units.iter().filter(|unit| family.kind(unit).is_some()) {
            if !found.iter().any(|known| known == unit) {
                found.push(unit.to_vec());
            }
        }
        if found.iter().all(|unit| is_known(unit)) {
            return Ok(());
        }
        let has = |kind| found.iter().any(|unit| family.kind(unit) == Some(kind));
        if !has(family.sequence()) && !self.known.is_empty() {
            // the driver takes all sets at once, and nothing tells it which one of the same number counts
            return Err(refused("sets for pictures that change without one for the sequence"));
        }
        let kept = self
            .known
            .iter()
            .filter(|unit| family.kind(unit).is_some_and(|kind| !has(kind)));
        let mut known: Vec<Vec<u8>> = kept.cloned().collect();
        known.append(&mut found);
        known.sort_by_key(|unit| family.kind(unit));
        self.known = Arc::new(known);
        Ok(())
    }
}

/// A picture together with the sets that it needs.
pub(crate) struct WithSets<Job> {
    pub(crate) job: Job,
    pub(crate) sets: SetsInUse,
}

/// The parser, with an eye on the parameter sets.
pub(crate) struct SetsPlanner<P> {
    planner: P,
    sets: Sets,
}

impl<P> SetsPlanner<P> {
    /// `config` is that of the planner.
    pub(crate) fn new(planner: P, family: Family, config: &[u8]) -> Result<Self> {
        Ok(Self {
            planner,
            sets: Sets::new(family, config)?,
        })
    }
}

impl<P: PicturePlanner> PicturePlanner for SetsPlanner<P> {
    type Job = WithSets<P::Job>;

    fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
        if let Some(config) = &packet.new_config {
            self.sets.configure(config)?;
        }
        self.sets.follow(&packet.data, self.sets.framing)?;
        self.planner.send(packet)
    }

    fn next_step(&mut self) -> Option<Step<Self::Job>> {
        Some(match self.planner.next_step()? {
            Step::Decode(job) => Step::Decode(WithSets {
                job,
                sets: Arc::clone(&self.sets.known),
            }),
            Step::Show(shown) => Step::Show(shown),
            Step::Release(surface) => Step::Release(surface),
        })
    }

    fn flush(&mut self) -> Result<()> {
        self.planner.flush()
    }
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use super::*;

    const RECORD: [u8; 17] = [1, 100, 0, 40, 0xFF, 0xE1, 0, 4, 0x67, 100, 0, 40, 1, 0, 2, 0x68, 9];

    #[test]
    fn sets_come_from_the_record() {
        let sets = Sets::new(Family::H264, &RECORD).unwrap();
        assert_eq!(*sets.known, [vec![0x67, 100, 0, 40], vec![0x68, 9]]);
        assert_eq!(sets.framing, Framing::Length(4));
        let cut = Sets::new(Family::H264, &RECORD[..10]).unwrap();
        assert!(cut.known.is_empty());
    }

    #[test]
    fn sets_of_hevc_come_from_the_record() {
        let mut record = vec![0; 22];
        record[0] = 1;
        record[21] = 3;
        record.push(2);
        record.extend([0xA0, 0, 1, 0, 3, 0x40, 1, 5]);
        record.extend([0xA1, 0, 1, 0, 3, 0x42, 1, 6]);
        assert_eq!(
            Family::Hevc.units_of_record(&record),
            [[0x40, 1, 5].as_slice(), &[0x42, 1, 6]]
        );
    }

    #[test]
    fn sets_in_the_stream_replace_older_ones() {
        let mut sets = Sets::new(Family::H264, &RECORD).unwrap();
        let before = Arc::clone(&sets.known);
        sets.follow(&[0, 0, 0, 2, 0x68, 9, 0, 0, 0, 2, 0x65, 1], Framing::Length(4))
            .unwrap();
        assert!(Arc::ptr_eq(&before, &sets.known));
        sets.follow(&[0, 0, 1, 0x67, 77, 0, 30, 0, 0, 1, 0x65, 1], Framing::StartCodes)
            .unwrap();
        assert_eq!(*sets.known, [vec![0x67, 77, 0, 30], vec![0x68, 9]]);
        sets.follow(&[0, 0, 1, 0x68, 8, 0, 0, 1, 0x65, 1], Framing::StartCodes)
            .unwrap_err();
    }

    /// Every packet is a picture.
    struct Pictures(Vec<Step<usize>>);

    impl PicturePlanner for Pictures {
        type Job = usize;

        fn send(&mut self, packet: &Packet<'_>) -> Result<()> {
            self.0.push(Step::Decode(packet.data.len()));
            Ok(())
        }

        fn next_step(&mut self) -> Option<Step<usize>> {
            self.0.pop()
        }

        fn flush(&mut self) -> Result<()> {
            self.0.push(Step::Release(1));
            Ok(())
        }
    }

    #[test]
    fn pictures_come_with_their_sets() {
        let mut planner = SetsPlanner::new(Pictures(Vec::new()), Family::H264, &RECORD).unwrap();
        let packet = Packet {
            track: 0,
            offset: 0,
            pts: None,
            dts: None,
            key: true,
            new_config: None,
            data: Cow::Borrowed(&[0, 0, 0, 4, 0x67, 77, 0, 30, 0, 0, 0, 2, 0x65, 1]),
        };
        planner.send(&packet).unwrap();
        let Some(Step::Decode(WithSets { job, sets })) = planner.next_step() else {
            panic!("no picture");
        };
        assert_eq!((job, sets.len()), (14, 2));
        assert_eq!(sets[0], [0x67, 77, 0, 30]);
        planner.flush().unwrap();
        assert!(matches!(planner.next_step(), Some(Step::Release(1))));
    }
}
