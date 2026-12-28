//! The pictures that are coded together, as work for several threads.

use std::sync::Arc;

use super::{
    cabac::Contexts,
    deblock::{Filter, squared_error, weighted_error},
    decide::Habits,
    effort::Effort,
    group::Role,
    headers::{self, SliceHeader},
    motion::MbInfo,
    picture::Picture,
    plan::{Link, Task},
    reference::{Movement, Reference, Stored},
    slice::{Rows, Slice},
    weights::Weights,
};
use crate::encoders::common::{EncoderConfig, crew::Pictures};

pub(super) struct Tasks<'a> {
    pub(super) tasks: Vec<Task>,
    pub(super) config: &'a EncoderConfig,
    pub(super) habits: Habits,
    pub(super) effort: Effort,
    /// Number of the picture parameter set.
    pub(super) set: u32,
}

/// A picture whose macroblocks are being decided.
pub(super) struct Open {
    lists: [Vec<Stored>; 2],
    qp: i32,
    rows: Rows,
}

pub(super) struct Decided {
    /// What a decoder shows.
    #[cfg(test)]
    pub(super) shown: Arc<Picture>,
    /// Squared error, weighted where the task has weights.
    pub(super) error: f64,
    filter_offset: i32,
    pub(super) stored: Option<Arc<Stored>>,
}

/// The pictures of a list with their weights for predicting `source`, unless no weight helps.
fn weighted(list: Vec<Stored>, source: &Picture) -> Vec<Stored> {
    let weights: Vec<Option<Weights>> = list
        .iter()
        .map(|stored| Weights::find(source, &stored.picture))
        .collect();
    let with_weights = |(stored, weights): (Stored, Option<Weights>)| match weights {
        Some(weights) => stored.with_weights(weights),
        None => stored,
    };
    list.into_iter().zip(weights).map(with_weights).collect()
}

/// `pictures` are the distances of the pictures of both lists.
fn movement(info: &MbInfo, pictures: &[Vec<i32>; 2]) -> Option<Movement> {
    let (list, ref_idx, vector) = info.motion[0].sources().next()?;
    Some((vector, -pictures[list][ref_idx]))
}

impl Tasks<'_> {
    const fn has_cabac(&self) -> bool {
        !self.config.for_old_players
    }

    fn slice<'o>(&'o self, task: &'o Task, open: &'o Open) -> Slice<'o> {
        Slice {
            source: &task.source,
            number: task.number,
            lists: open.lists.each_ref().map(Vec::as_slice),
            qp: open.qp,
            qps: &task.qps,
            contexts: Contexts::new(open.qp, task.role == Role::Key, headers::CABAC_INIT_IDC as usize),
            cabac: self.has_cabac(),
            habits: self.habits,
            effort: self.effort,
        }
    }
}

impl Pictures for Tasks<'_> {
    type Open = Open;
    type Decided = Decided;
    type Written = Vec<u8>;

    fn count(&self) -> usize {
        self.tasks.len()
    }

    fn needs(&self, picture: usize) -> Vec<usize> {
        let links = self.tasks[picture].lists.iter().flatten();
        links
            .filter_map(|link| match link {
                Link::Task(task) => Some(*task),
                Link::Coded(_) => None,
            })
            .collect()
    }

    fn rank(&self, picture: usize) -> usize {
        match self.tasks[picture].role {
            Role::Key | Role::Forward => 0,
            Role::Middle => 1,
            Role::Leaf => 2,
        }
    }

    fn open(&self, picture: usize, needed: Vec<Arc<Decided>>) -> Open {
        let task = &self.tasks[picture];
        let mut needed = needed.into_iter();
        let [before, behind] = task.lists.each_ref().map(|list| -> Vec<Stored> {
            let stored = list.iter().map(|link| match link {
                Link::Coded(stored) => Arc::clone(stored),
                Link::Task(_) => {
                    let decided = needed.next().expect("every needed picture");
                    Arc::clone(decided.stored.as_ref().expect("a picture for others"))
                }
            });
            stored.map(|stored| Stored::clone(&stored)).collect()
        });
        let before = if task.role == Role::Forward && self.has_cabac() {
            weighted(before, &task.source)
        } else {
            before
        };
        let Picture {
            mb_width, mb_height, ..
        } = *task.source;
        let count = task.qps.len() as i32;
        Open {
            lists: [before, behind],
            qp: (task.qps.iter().sum::<i32>() + count / 2) / count,
            rows: Rows::new(mb_width, mb_height),
        }
    }

    fn work(&self, picture: usize, open: &Open) {
        self.slice(&self.tasks[picture], open).work(&open.rows);
    }

    fn has_room(&self, open: &Open, threads: usize) -> bool {
        open.rows.has_room(threads)
    }

    fn finish(&self, picture: usize, open: &Open, _: usize) -> Decided {
        let task = &self.tasks[picture];
        let (mut recon, infos) = open.rows.picture(&self.slice(task, open));
        let pictures = open.lists.each_ref().map(|list| {
            let distances = list.iter().map(|stored| (stored.number - task.number) as i32);
            distances.collect()
        });
        let filter = Filter::new(&infos, &pictures, recon.mb_width);
        let start = open.lists[0].first().map_or(0, |stored| stored.filter_offset);
        let filter_offset = filter.best_offset(&task.source, &recon, start);
        filter.apply(&mut recon, 0, filter_offset);
        let error = match &task.weights {
            Some(weights) => weighted_error(&task.source, &recon, weights),
            None => squared_error(&task.source, &recon) as f64,
        };
        let recon = Arc::new(recon);
        let stored = task.role.is_reference().then(|| {
            Arc::new(Stored {
                samples: Reference::new(&recon),
                weights: None,
                picture: Arc::clone(&recon),
                number: task.number,
                filter_offset,
                motion: infos.iter().map(|info| info.motion).collect(),
                movements: infos.iter().map(|info| movement(info, &pictures)).collect(),
            })
        });
        Decided {
            #[cfg(test)]
            shown: recon,
            error,
            filter_offset,
            stored,
        }
    }

    fn write(&self, picture: usize, open: &Open, decided: &Decided) -> Vec<u8> {
        let task = &self.tasks[picture];
        let header = SliceHeader {
            set: self.set,
            role: task.role,
            frame_num: task.frame_num,
            idr_id: task.idr_id,
            position: self.config.reorders().then_some(task.position),
            references: open.lists.each_ref().map(Vec::len),
            order: task.order.clone(),
            weights: open.lists[0].iter().map(|stored| stored.weights).collect(),
            qp: open.qp,
            cabac: self.has_cabac(),
            filter_offset_div2: decided.filter_offset,
        };
        header.with_data(&self.slice(task, open).write(&open.rows))
    }
}
