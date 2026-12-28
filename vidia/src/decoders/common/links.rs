//! Which frames have to be decoded for the sake of some of them.
//!
//! A decoder reads from the headers what each frame is decoded from ([`Follower`]), [`Plan`] goes back from the
//! wanted frames to everything they need, and [`VideoDecoder::send_needed`](crate::decoders::common::VideoDecoder::send_needed) decodes
//! no more than that.

/// How much of a frame is needed.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum Need {
    #[default]
    Nothing,
    /// What the headers and the entropy coder leave behind for later frames, but no samples.
    State,
    Everything,
}

/// A frame by its place in the order of decoding, counted from the first one that a follower saw.
pub type FrameNumber = u64;

/// What a frame is decoded from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Links {
    /// Those it is predicted from, which only count when its samples are needed.
    pub samples: Vec<FrameNumber>,
    /// The one that leaves behind what its headers and entropy coder start with.
    pub state: Option<FrameNumber>,
}

/// Reads the headers of packets in the order of decoding, from one where decoding can start.
pub trait Follower: Send {
    /// Takes a new configuration of the container, which holds from the next packet on.
    fn configure(&mut self, _config: &[u8]) {}

    /// The frames of a packet in the order of [`Plan`], none when the headers do not tell enough. It can go on behind
    /// such a packet, whose frames count as none.
    fn follow(&mut self, packet: &[u8]) -> Option<Vec<Links>>;

    /// Whether the last picture may go on in the next packet, such as with its other field.
    fn awaits_more(&self) -> bool {
        false
    }

    /// Whether one decoder may end before the last packet and another one begin with it, so that both together show the same
    /// frames as one for all. The last packet has a key picture that nothing behind refers past.
    fn may_part(&self) -> bool {
        true
    }

    /// What the frames of later packets may be decoded from.
    fn stored(&self) -> Links;
}

/// Followers of codecs with one picture in a packet use the decoder itself, which has numbers of its own for pictures.
#[derive(Default)]
pub struct PacketNumbers {
    /// Pictures with the numbers of their packets.
    latest: Vec<(u64, FrameNumber)>,
    next: FrameNumber,
}

impl PacketNumbers {
    /// More pictures than ever wait for others to refer to them.
    const REMEMBERED: usize = 64;

    /// The packets that these pictures came with, without those that nobody knows.
    pub fn of(&self, pictures: impl IntoIterator<Item = u64>) -> Vec<FrameNumber> {
        let number = |picture| self.latest.iter().rfind(|(known, _)| *known == picture);
        let numbers = pictures.into_iter().filter_map(number);
        let mut numbers: Vec<_> = numbers.map(|&(_, number)| number).collect();
        numbers.sort_unstable();
        numbers.dedup();
        numbers
    }

    /// Counts a packet with these pictures and their references as one frame, or as none when it has no picture.
    pub fn add(&mut self, pictures: &[(u64, Vec<u64>)]) -> Vec<Links> {
        if pictures.is_empty() {
            return Vec::new();
        }
        let sources = pictures.iter().flat_map(|(_, sources)| sources);
        let samples = self.of(sources.copied());
        let own = pictures.iter().map(|&(picture, _)| (picture, self.next));
        self.latest.extend(own);
        let excess = self.latest.len().saturating_sub(Self::REMEMBERED);
        self.latest.drain(..excess);
        self.next += 1;
        vec![Links { samples, state: None }]
    }
}

/// What is needed of the frames of some packets that follow each other.
pub struct Plan {
    /// Place of the first frame of each packet, and the end.
    starts: Vec<usize>,
    needs: Vec<Need>,
}

impl Plan {
    /// Every packet comes with its frames as a follower returned them, and with whether they are wanted. `first` is the
    /// number of the first frame, `stored` is what packets behind these may be decoded from.
    pub fn new(packets: &[(Option<Vec<Links>>, bool)], first: FrameNumber, stored: &Links) -> Self {
        let mut starts = vec![0];
        let mut links = Vec::new();
        let mut needs = Vec::new();
        for (frames, is_wanted) in packets {
            let need = if *is_wanted { Need::Everything } else { Need::Nothing };
            if let Some(frames) = frames {
                links.extend(frames);
                needs.resize(links.len(), need);
            } else {
                // it may refer to anything
                needs.fill(Need::Everything);
            }
            starts.push(links.len());
        }
        let place = |number: FrameNumber| number.checked_sub(first).and_then(|place| usize::try_from(place).ok());
        let raise = |needs: &mut [Need], number, need: Need| {
            if let Some(known) = place(number).and_then(|place| needs.get_mut(place)) {
                *known = need.max(*known);
            }
        };
        for &number in &stored.samples {
            raise(&mut needs, number, Need::Everything);
        }
        if let Some(number) = stored.state {
            raise(&mut needs, number, Need::State);
        }
        for index in (0..links.len()).rev() {
            let (Some(links), Some(&need)) = (links.get(index), needs.get(index)) else {
                continue;
            };
            if need == Need::Everything {
                for &number in &links.samples {
                    raise(&mut needs, number, Need::Everything);
                }
            }
            if let Some(number) = links.state.filter(|_| need != Need::Nothing) {
                raise(&mut needs, number, Need::State);
            }
        }
        Self { starts, needs }
    }

    /// For the frames of the packet with this index. Without any the headers were of no help, and it has to be decoded.
    pub fn of_packet(&self, index: usize) -> &[Need] {
        let range = self.starts.get(index).zip(self.starts.get(index + 1));
        range
            .and_then(|(&start, &end)| self.needs.get(start..end))
            .unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EVERYTHING: Need = Need::Everything;
    const STATE: Need = Need::State;
    const NOTHING: Need = Need::Nothing;

    fn frame(samples: &[FrameNumber], state: Option<FrameNumber>, is_wanted: bool) -> (Option<Vec<Links>>, bool) {
        let samples = samples.to_vec();
        (Some(vec![Links { samples, state }]), is_wanted)
    }

    fn needs(plan: &Plan, count: usize) -> Vec<Need> {
        (0..count).flat_map(|index| plan.of_packet(index).to_vec()).collect()
    }

    #[test]
    fn only_the_way_to_the_wanted_frame_is_needed() {
        let packets = [
            frame(&[], None, false),
            frame(&[10], None, false),
            frame(&[10, 11], None, false),
            frame(&[10, 11], None, true),
            frame(&[11, 12], None, false),
        ];
        let plan = Plan::new(&packets, 10, &Links::default());
        assert_eq!(needs(&plan, 5), [EVERYTHING, EVERYTHING, NOTHING, EVERYTHING, NOTHING]);
        let stored = Links {
            samples: vec![3, 14],
            state: None,
        };
        assert_eq!(needs(&Plan::new(&packets, 10, &stored), 5), [EVERYTHING; 5]);
    }

    #[test]
    fn state_does_without_references() {
        let packets = [
            frame(&[], None, false),
            frame(&[0], Some(0), false),
            frame(&[1], Some(1), false),
            frame(&[0], Some(2), true),
        ];
        let plan = Plan::new(&packets, 0, &Links::default());
        assert_eq!(needs(&plan, 4), [EVERYTHING, STATE, STATE, EVERYTHING]);
        let stored = Links {
            samples: Vec::new(),
            state: Some(2),
        };
        let plan = Plan::new(&packets[..3], 0, &stored);
        assert_eq!(needs(&plan, 3), [STATE; 3]);
    }

    #[test]
    fn pictures_get_the_numbers_of_their_packets() {
        let mut numbers = PacketNumbers::default();
        assert!(numbers.add(&[]).is_empty());
        assert_eq!(numbers.add(&[(7, vec![3])]), [Links::default()]);
        assert_eq!(numbers.add(&[(8, vec![7]), (9, vec![8, 7])])[0].samples, [0]);
        assert_eq!(numbers.of([9, 7, 8, 3]), [0, 1]);
    }

    #[test]
    fn unknown_packets_need_all_before_them() {
        let packets = [frame(&[], None, false), (None, false), frame(&[0], None, false)];
        let plan = Plan::new(&packets, 0, &Links::default());
        assert_eq!(plan.of_packet(0), [EVERYTHING]);
        assert!(plan.of_packet(1).is_empty());
        assert_eq!(plan.of_packet(2), [NOTHING]);
        assert!(plan.of_packet(3).is_empty());
    }
}
