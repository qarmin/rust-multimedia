//! Whether pictures of a video are worth coding in groups with some of them predicted from later ones.

/// Groups after which the encoder tries again whether this kind of video gains from them, twice as many each time that nothing changed.
const TRIAL_DISTANCE: u32 = 8;
const LONGEST_DISTANCE: u32 = 64;
/// A group that is this many times as expensive as the last tried one, or as cheap, is of another kind.
const OTHER_KIND: f64 = 1.6;

/// Whether pictures are coded in groups or one after the other, as found by coding a few of them in both ways.
#[derive(Debug, Default)]
pub struct Habit {
    grouped: bool,
    /// Groups until the next trial.
    remaining: u32,
    /// Between the last trial and the next one.
    distance: u32,
    /// Cost of the last tried group.
    usual: f64,
    /// Nothing is tried.
    is_settled: bool,
}

impl Habit {
    /// Always groups, which suit most videos, without the time of trials.
    pub fn settled() -> Self {
        Self {
            grouped: true,
            is_settled: true,
            ..Self::default()
        }
    }

    pub const fn wants_trial(&self) -> bool {
        self.remaining == 0 && !self.is_settled
    }

    /// Groups that will be coded in the usual way when none of them is of another kind.
    pub const fn groups_until_trial(&self) -> u32 {
        if self.is_settled { u32::MAX } else { self.remaining }
    }

    pub const fn is_grouped(&self) -> bool {
        self.grouped
    }

    pub fn learn(&mut self, apart: f64, grouped: f64) {
        let is_better = grouped < apart;
        self.distance = if self.distance == 0 || is_better != self.grouped {
            TRIAL_DISTANCE
        } else {
            LONGEST_DISTANCE.min(2 * self.distance)
        };
        self.grouped = is_better;
        self.usual = apart.min(grouped);
        self.remaining = self.distance;
    }

    /// Takes in the cost of a group that was coded as one without a trial, as nothing else promised more.
    pub fn trust(&mut self, grouped: f64) {
        self.learn(f64::INFINITY, grouped);
    }

    /// Takes in the cost of a group that was coded in the usual way only.
    pub fn follow(&mut self, cost: f64) {
        if self.is_settled {
            return;
        }
        let other = cost > self.usual * OTHER_KIND || cost * OTHER_KIND < self.usual;
        if other {
            (self.remaining, self.distance) = (0, 0);
        } else {
            self.remaining -= 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn groups_until_trial(habit: &mut Habit) -> u32 {
        let mut groups = 0;
        while !habit.wants_trial() {
            habit.follow(1.0);
            groups += 1;
        }
        groups
    }

    #[test]
    fn trials_become_rare_until_something_changes() {
        let mut habit = Habit::default();
        let distances = [8, 16, 32, 64, 64].map(|_| {
            habit.learn(2.0, 1.0);
            groups_until_trial(&mut habit)
        });
        assert_eq!(distances, [8, 16, 32, 64, 64]);
        habit.learn(1.0, 2.0);
        assert!(!habit.is_grouped());
        assert_eq!(groups_until_trial(&mut habit), 8);
        habit.trust(1.0);
        assert!(habit.is_grouped());
        habit.follow(2.0);
        assert!(habit.wants_trial());
    }

    #[test]
    fn a_settled_one_never_tries() {
        let mut habit = Habit::settled();
        habit.follow(1.0);
        habit.follow(100.0);
        assert!(habit.is_grouped() && !habit.wants_trial());
        assert_eq!(habit.groups_until_trial(), u32::MAX);
    }
}
