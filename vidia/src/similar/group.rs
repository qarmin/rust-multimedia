use std::{
    sync::{Mutex, PoisonError},
    time::Duration,
};

use super::{
    compare::{CompareOptions, Match, compare, is_duration_close},
    signature::Signature,
};
use crate::{
    control::{Control, Stage, Unit},
    error::{Error, Result},
    threads::Threads,
};

/// Similar videos, each compared directly with the reference, so that a chain of small differences never joins
/// unrelated ones.
#[derive(Debug, Clone, PartialEq)]
pub struct Group {
    /// Index of the video that has the most similar ones in this group.
    pub reference: usize,
    /// The others, the most similar first.
    pub members: Vec<Member>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Member {
    /// Index into the slice given to [`find_similar`].
    pub index: usize,
    /// How this video relates to the reference.
    pub found: Match,
}

/// Compares all videos and groups the similar ones; every video is in one group at most. Clips are only looked for when
/// all signatures have the scenes for it: one without them is an error, as its clips would be missed without a word.
pub fn find_similar(
    signatures: &[Signature],
    options: &CompareOptions,
    threads: &Threads,
    control: &Control,
) -> Result<Vec<Group>> {
    if options.clips.is_some() && !signatures.iter().all(Signature::has_scenes) {
        return Err(Error::Unsupported(
            "finding clips with signatures made without SignatureOptions::clips".to_owned(),
        ));
    }
    let mut by_duration: Vec<usize> = (0..signatures.len()).collect();
    by_duration.sort_by(|&a, &b| signatures[b].duration.cmp(&signatures[a].duration));

    let meter = control.stage(Stage::Comparing, Unit::Files, signatures.len() as u64, 1.0);
    let pairs = Mutex::new(Vec::new());
    threads.run(by_duration.iter().enumerate(), |(place, &first)| {
        let mut found = Vec::new();
        for &second in by_duration.iter().skip(place + 1) {
            let (a, b) = (&signatures[first], &signatures[second]);
            let is_done = options.clips.is_none() && !is_duration_close(a.duration, b.duration, options);
            if control.is_cancelled() || is_done {
                break;
            }
            found.extend(compare(a, b, options).map(|result| (first, second, result)));
        }
        meter.add(1);
        pairs.lock().unwrap_or_else(PoisonError::into_inner).extend(found);
    });
    let mut pairs = pairs.into_inner().unwrap_or_else(PoisonError::into_inner);
    control.check()?;
    control.finish();
    pairs.sort_unstable_by_key(|&(first, second, _)| (first, second));
    let durations: Vec<_> = signatures.iter().map(|signature| signature.duration).collect();
    Ok(group(&durations, &pairs))
}

fn group(durations: &[Duration], pairs: &[(usize, usize, Match)]) -> Vec<Group> {
    let count = durations.len();
    let mut similar: Vec<Vec<Member>> = vec![Vec::new(); count];
    for &(first, second, found) in pairs {
        similar[first].push(Member { index: second, found });
        similar[second].push(Member {
            index: first,
            found: found.reversed(),
        });
    }
    let mut references: Vec<usize> = (0..count).filter(|&index| !similar[index].is_empty()).collect();
    // of equally connected videos the longest, so that clips are described as parts of their source
    references.sort_by(|&a, &b| {
        let by_links = similar[b].len().cmp(&similar[a].len());
        by_links.then(durations[b].cmp(&durations[a])).then(a.cmp(&b))
    });
    let mut is_grouped = vec![false; count];
    let mut groups = Vec::new();
    for reference in references {
        if is_grouped[reference] {
            continue;
        }
        let mut members = std::mem::take(&mut similar[reference]);
        members.retain(|member| !is_grouped[member.index]);
        if members.is_empty() {
            continue;
        }
        members.sort_by(|a, b| b.found.similarity.total_cmp(&a.found.similarity));
        is_grouped[reference] = true;
        for member in &members {
            is_grouped[member.index] = true;
        }
        groups.push(Group { reference, members });
    }
    groups
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::similar::Relation;

    fn pair(first: usize, second: usize, similarity: f32) -> (usize, usize, Match) {
        let found = Match {
            similarity,
            relation: Relation::ClipOf {
                start: Duration::from_secs(2),
            },
            mirrored: false,
        };
        (first, second, found)
    }

    #[test]
    fn groups_form_around_the_best_connected_video() {
        let groups = group(
            &[Duration::from_secs(1); 6],
            &[pair(0, 1, 0.8), pair(1, 2, 0.9), pair(2, 3, 0.8), pair(4, 5, 0.7)],
        );
        let summary: Vec<_> = groups
            .iter()
            .map(|group| {
                let members = group.members.iter().map(|member| member.index);
                (group.reference, members.collect::<Vec<_>>())
            })
            .collect();
        assert_eq!(summary, [(1, vec![2, 0]), (4, vec![5])]);
        assert_eq!(
            groups[0].members[1].found.relation,
            Relation::Contains {
                start: Duration::from_secs(2)
            }
        );
    }
}
