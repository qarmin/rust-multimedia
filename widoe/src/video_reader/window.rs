//! Looks ahead over the references of many packets, to leave out those that no wanted picture needs.

use std::{borrow::Cow, collections::VecDeque};

use super::shortcut::DEPTH;
use crate::{
    decoders::common::links::{Follower, FrameNumber, Links, Need, Plan},
    media::Packet,
};

/// Packets looked at together. The more there are, the more often it is known that nothing refers to a picture again.
const LENGTH: usize = 256;
/// Bound of the memory for packets that do not lie in the file as a whole.
const MAX_COPIED_BYTES: usize = 1 << 26;

/// Whether a packet is wanted, told by its place among those looked at, the packet itself being the first.
pub(super) enum Wanted {
    /// Nothing behind these packets is wanted.
    UpTo(Vec<bool>),
    /// All behind these are needed or may be.
    AndMaybeMore(Vec<bool>),
}

struct Looked {
    links: Option<Vec<Links>>,
    /// See [`Follower::awaits_more`].
    awaits_more: bool,
}

pub(super) struct Window {
    follower: Box<dyn Follower>,
    /// Number of the first frame of the next packet.
    next: FrameNumber,
    /// References of the next packets, as far as they were looked at.
    looked: VecDeque<Looked>,
    /// What is decided already for the next packets.
    needs: VecDeque<Vec<Need>>,
}

impl Window {
    pub(super) const fn new(follower: Box<dyn Follower>) -> Self {
        Self {
            follower,
            next: 0,
            looked: VecDeque::new(),
            needs: VecDeque::new(),
        }
    }

    pub(super) fn is_settled(&self) -> bool {
        self.needs.is_empty()
    }

    /// Whether to read more packets ahead. `is_over` tells whether a packet is behind all that is wanted.
    pub(super) fn is_open(&self, ahead: &VecDeque<Packet<'_>>, is_over: impl Fn(&Packet<'_>) -> bool) -> bool {
        if !self.is_settled() {
            return false;
        }
        let copied = |packet: &Packet<'_>| match &packet.data {
            Cow::Owned(data) => data.len(),
            Cow::Borrowed(_) => 0,
        };
        let is_far_behind = || ahead.iter().rev().nth(DEPTH).is_some_and(&is_over);
        ahead.len() < DEPTH
            || (ahead.len() < LENGTH && ahead.iter().map(copied).sum::<usize>() < MAX_COPIED_BYTES && !is_far_behind())
    }

    /// Reads the references of a packet and of those behind it.
    pub(super) fn look(&mut self, packet: &Packet<'_>, ahead: &VecDeque<Packet<'_>>) {
        let new = std::iter::once(packet).chain(ahead).skip(self.looked.len());
        for packet in new {
            if let Some(config) = &packet.new_config {
                self.follower.configure(config);
            }
            self.looked.push_back(Looked {
                links: self.follower.follow(&packet.data),
                awaits_more: self.follower.awaits_more(),
            });
        }
    }

    /// Whether a packet has no picture, by its place among those looked at.
    pub(super) fn is_empty(&self, index: usize) -> bool {
        let links = self.looked.get(index).and_then(|looked| looked.links.as_ref());
        links.is_some_and(Vec::is_empty)
    }

    /// Decides about as many packets as it is told whether they are wanted.
    pub(super) fn settle(&mut self, wanted: Wanted) {
        let (is_wanted, may_follow) = match wanted {
            Wanted::UpTo(is_wanted) => (is_wanted, false),
            Wanted::AndMaybeMore(is_wanted) => (is_wanted, true),
        };
        let stored = if may_follow {
            self.follower.stored()
        } else {
            Links::default()
        };
        let mut count = is_wanted.len();
        // the last wanted packet may have only one field, or some of the slices
        let goes_on = |count: usize| {
            let last = count.checked_sub(1).and_then(|last| self.looked.get(last));
            last.is_some_and(|last| last.awaits_more)
        };
        while !may_follow && count < self.looked.len() && goes_on(count) {
            count += 1;
        }
        let is_wanted = is_wanted.into_iter().chain(std::iter::repeat(may_follow));
        let packets: Vec<_> = self
            .looked
            .iter()
            .map(|looked| looked.links.clone())
            .zip(is_wanted)
            .collect();
        let plan = Plan::new(&packets, self.next, &stored);
        self.needs
            .extend((0..count).map(|index| plan.of_packet(index).to_vec()));
    }

    /// What is needed of the next packet.
    pub(super) fn take(&mut self) -> Vec<Need> {
        let links = self.looked.pop_front().and_then(|looked| looked.links);
        self.next += links.map_or(0, |links| links.len() as FrameNumber);
        self.needs.pop_front().unwrap_or_default()
    }
}
