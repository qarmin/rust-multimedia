//! The index that ASF files have behind their packets: for every second the packet with the key picture to begin with.

use super::header::{Guid, MILLISECONDS, OBJECT_HEADER, SIMPLE_INDEX, TICKS_PER_MILLISECOND};

/// Behind the header of the object: the identifier of the file, the time between two entries, the largest number of packets and that of entries.
const FIXED: usize = OBJECT_HEADER + size_of::<Guid>() + size_of::<u64>() + 2 * size_of::<u32>();
const ENTRY: usize = size_of::<u32>() + size_of::<u16>();
/// A day has fewer. More would only come from times that are wrong.
const MOST_ENTRIES: u32 = 100_000;

#[derive(Debug, Clone, Copy)]
struct KeyPlace {
    /// In milliseconds, the preroll included.
    time: u32,
    first_packet: u32,
    packets: u16,
}

/// Where the key pictures of a video are.
#[derive(Debug, Default)]
pub(super) struct KeyPlaces {
    keys: Vec<KeyPlace>,
    /// Time of the last picture.
    last_time: u32,
}

impl KeyPlaces {
    /// Notes the time of any picture.
    pub(super) fn reach(&mut self, time: u32) {
        self.last_time = self.last_time.max(time);
    }

    /// Notes a piece of a key picture and the number of its packet.
    pub(super) fn add(&mut self, is_first: bool, time: u32, packet: u64) {
        let packet = u32::try_from(packet).unwrap_or(u32::MAX);
        if is_first {
            self.keys.push(KeyPlace {
                time,
                first_packet: packet,
                packets: 1,
            });
        } else if let Some(key) = self.keys.last_mut() {
            let packets = packet.saturating_sub(key.first_packet).saturating_add(1);
            key.packets = u16::try_from(packets).unwrap_or(u16::MAX);
        }
    }

    /// The whole object, `None` without any key picture.
    pub(super) fn index(&self, file_id: Guid) -> Option<Vec<u8>> {
        let (mut current, mut following) = self.keys.split_first()?;
        let interval = MILLISECONDS.max(self.last_time.div_ceil(MOST_ENTRIES));
        let count = self.last_time / interval + 1;
        let size = FIXED + count as usize * ENTRY;
        let most_packets = self.keys.iter().map(|key| u32::from(key.packets)).max()?;
        let mut object = Vec::with_capacity(size);
        object.extend(SIMPLE_INDEX);
        object.extend((size as u64).to_le_bytes());
        object.extend(file_id);
        object.extend((u64::from(interval) * TICKS_PER_MILLISECOND).to_le_bytes());
        object.extend(most_packets.to_le_bytes());
        object.extend(count.to_le_bytes());
        for time in (0..count).map(|number| number * interval) {
            while let Some((next, rest)) = following.split_first().filter(|(next, _)| next.time <= time) {
                (current, following) = (next, rest);
            }
            object.extend(current.first_packet.to_le_bytes());
            object.extend(current.packets.to_le_bytes());
        }
        Some(object)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_second_has_the_key_picture_before_it() {
        let mut places = KeyPlaces::default();
        assert!(places.index([0; 16]).is_none());
        places.add(true, 500, 0);
        places.add(false, 500, 1);
        places.add(true, 1000, 4);
        places.add(true, 2500, 9);
        places.reach(3100);
        let object = places.index([7; 16]).unwrap();
        assert_eq!(object.len(), FIXED + 4 * ENTRY);
        assert_eq!(object[16..24], (object.len() as u64).to_le_bytes());
        assert_eq!(object[24..40], [7; 16]);
        assert_eq!(object[40..48], 10_000_000_u64.to_le_bytes());
        assert_eq!(object[48..56], [2, 0, 0, 0, 4, 0, 0, 0]);
        assert_eq!(
            object[FIXED..],
            [0, 0, 0, 0, 2, 0, 4, 0, 0, 0, 1, 0, 4, 0, 0, 0, 1, 0, 9, 0, 0, 0, 1, 0]
        );
    }

    #[test]
    fn wrong_times_make_no_endless_index() {
        let mut places = KeyPlaces::default();
        places.add(true, 0, 0);
        places.reach(u32::MAX);
        assert!(places.index([0; 16]).unwrap().len() <= FIXED + (MOST_ENTRIES as usize + 1) * ENTRY);
    }
}
