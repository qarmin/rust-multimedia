//! The steps of groups as jobs, and which of them need others.

use crate::encoders::common::group::{Coding, Layer, SLOTS, Step};

/// Something that is sent.
#[derive(Clone, Copy)]
pub enum Job<'a, P> {
    /// A picture that nothing else is needed for; it fills all slots. `number` is that in the order of showing.
    Key { picture: &'a P, number: u32 },
    /// A picture of the group behind the picture that is shown as number `start`.
    Code { picture: &'a P, coding: Coding, start: u32 },
    /// Shows a picture that was coded before.
    Show { slot: u8 },
}

impl<P> Job<'_, P> {
    /// Whether a decoder shows a picture at this point.
    pub const fn is_shown(&self) -> bool {
        match self {
            Self::Code { coding, .. } => coding.is_shown,
            Self::Key { .. } | Self::Show { .. } => true,
        }
    }
}

/// The slots that a job looks into.
fn used_slots<P>(job: &Job<P>) -> impl Iterator<Item = u8> + use<P> {
    let slots = match *job {
        Job::Key { .. } => [None; 3],
        Job::Code { coding, .. } => [Some(coding.before), coding.older, coding.after],
        Job::Show { slot } => [Some(slot), None, None],
    };
    slots.into_iter().flatten()
}

/// What a job needs of others.
pub struct Links {
    /// Slots that other jobs have filled, with the number of the job.
    pub needs: Vec<(u8, usize)>,
    /// The lowest are the most urgent, as others wait for them.
    pub rank: usize,
}

const fn rank<P>(job: &Job<P>) -> usize {
    match job {
        Job::Key { .. } => 0,
        Job::Code { coding, .. } => match coding.layer {
            Layer::Row | Layer::RowEnd | Layer::Anchor => 0,
            Layer::Inner(depth) => 1 + depth,
            Layer::Leaf => SLOTS,
        },
        Job::Show { .. } => SLOTS + 1,
    }
}

/// What every job needs.
pub fn links<P>(jobs: &[Job<P>]) -> Vec<Links> {
    // the jobs that filled the slots last; none for what was there before all of them
    let mut fillers = [None; SLOTS];
    let links = jobs.iter().enumerate().map(|(index, job)| {
        let filled = |slot: u8| Some((slot, fillers[usize::from(slot)]?));
        let links = Links {
            needs: used_slots(job).filter_map(filled).collect(),
            rank: rank(job),
        };
        match job {
            Job::Key { .. } => fillers = [Some(index); SLOTS],
            Job::Code { coding, .. } => {
                if let Some(slot) = coding.keep {
                    fillers[usize::from(slot)] = Some(index);
                }
            }
            Job::Show { .. } => {}
        }
        links
    });
    links.collect()
}

/// The jobs of a group whose first picture follows the one that is shown as number `start`.
pub fn group_jobs<P>(steps: Vec<Step>, pictures: &[P], start: u32) -> impl Iterator<Item = Job<'_, P>> {
    steps.into_iter().map(move |step| match step {
        Step::Code(coding) => Job::Code {
            picture: &pictures[coding.number - 1],
            coding,
            start,
        },
        Step::Show { slot } => Job::Show { slot },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::encoders::common::group::{Groups, LONGEST_GROUP, Order};

    #[test]
    fn jobs_need_only_those_before_them_that_fill_their_slots() {
        for (count, order) in (1..=LONGEST_GROUP).flat_map(|count| [(count, Order::Row), (count, Order::Middles)]) {
            let pictures = vec![(); count];
            let mut groups = Groups::default();
            let mut jobs = vec![Job::Key {
                picture: &pictures[0],
                number: 0,
            }];
            for _ in 0..4 {
                jobs.extend(group_jobs(groups.plan(count, order), &pictures, 0));
            }
            let links = links(&jobs);
            for (index, (job, link)) in jobs.iter().zip(&links).enumerate() {
                assert_eq!(
                    link.needs.len(),
                    used_slots(job).count(),
                    "the key picture has filled every slot"
                );
                for &(slot, filler) in &link.needs {
                    assert!(filler < index);
                    let keeps = |job: &Job<()>| match job {
                        Job::Key { .. } => true,
                        Job::Code { coding, .. } => coding.keep == Some(slot),
                        Job::Show { .. } => false,
                    };
                    assert_eq!((0..index).rev().find(|&index| keeps(&jobs[index])), Some(filler));
                    assert!(links[filler].rank <= link.rank);
                }
            }
        }
    }

    #[test]
    fn jobs_without_a_key_picture_use_what_was_there() {
        let pictures = [(); LONGEST_GROUP];
        let jobs: Vec<_> = group_jobs(Groups::default().plan(LONGEST_GROUP, Order::Middles), &pictures, 3).collect();
        let links = links(&jobs);
        assert!(links[0].needs.is_empty());
        assert_eq!(links[1].needs.iter().map(|need| need.1).collect::<Vec<_>>(), [0]);
    }
}
