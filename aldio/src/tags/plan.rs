//! Changes of a file as pieces that replace others, so that a tag that fits is written in place.

use std::{
    ffi::OsString,
    fs::{self, File},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    ops::Range,
    path::Path,
};

use super::{
    TagEdit,
    data::Parts,
    files::{Purpose, Tagged},
};
use crate::{
    control::{Cancel, Control, Stage, drop_elsewhere, remove, wait_for},
    error::{Error, Result},
    input::Input,
    output::Output,
    problem::Problems,
    slow_file::SlowFile,
    source::{FileSource, Source},
};

/// Longest change that is written into the file itself. Once it has begun it cannot be stopped, or the file would be damaged.
const MOST_IN_PLACE: u64 = 1 << 24;

#[derive(Debug, Clone)]
pub(super) enum Data {
    Parts(Parts),
    /// The number and the checksum of a page of Ogg, of which there may be millions.
    Field([u8; 8]),
}

impl Data {
    pub(super) const fn len(&self) -> u64 {
        match self {
            Self::Parts(parts) => parts.len() as u64,
            Self::Field(field) => field.len() as u64,
        }
    }

    fn write(&self, out: &mut Output<'_>) -> Result<()> {
        match self {
            Self::Parts(parts) => parts.write(out),
            Self::Field(field) => out.write(field),
        }
    }
}

/// Bytes that take the place of others.
#[derive(Debug, Clone)]
pub(super) struct Splice {
    pub(super) place: Range<u64>,
    pub(super) data: Data,
}

impl Splice {
    pub(super) const fn new(place: Range<u64>, data: Parts) -> Self {
        Self {
            place,
            data: Data::Parts(data),
        }
    }
}

/// What has to change in a file for new tags.
#[derive(Debug, Clone)]
pub struct TagPlan {
    /// In the order of the file.
    splices: Vec<Splice>,
    size: u64,
}

impl TagPlan {
    pub(super) fn new(mut splices: Vec<Splice>, size: u64) -> Self {
        splices.retain(|splice| !splice.place.is_empty() || splice.data.len() > 0);
        splices.sort_by_key(|splice| splice.place.start);
        Self { splices, size }
    }

    pub const fn is_empty(&self) -> bool {
        self.splices.is_empty()
    }

    /// Whether nothing in the file moves.
    pub fn is_in_place(&self) -> bool {
        let mut splices = self.splices.iter();
        splices.all(|Splice { place, data }| place.end - place.start == data.len())
    }

    /// Whether nothing that stays would have to move: only what stands at the very end gets another length.
    fn leaves_the_rest(&self) -> bool {
        let is_same = |splice: &&Splice| splice.place.end - splice.place.start == splice.data.len();
        let at_end = self.splices.get(self.splices.iter().take_while(is_same).count()..);
        let follow = |pair: &[Splice]| matches!(pair, [first, second] if first.place.end == second.place.start);
        at_end.is_none_or(|at_end| {
            at_end.last().is_none_or(|last| last.place.end == self.size) && at_end.windows(2).all(follow)
        })
    }

    fn new_size(&self) -> u64 {
        let replaced: u64 = self
            .splices
            .iter()
            .map(|splice| splice.place.end - splice.place.start)
            .sum();
        (self.size + self.changed_bytes()).saturating_sub(replaced)
    }

    fn changed_bytes(&self) -> u64 {
        self.splices.iter().map(|splice| splice.data.len()).sum()
    }

    /// Writes the whole new file.
    pub fn write(&self, source: impl Source, out: &mut (impl Write + Seek), control: &Control) -> Result<()> {
        control.cancel.check()?;
        let control = control.part(Stage::Writing, 0, 1);
        let mut input = Input::new(Box::new(source), control.clone());
        let mut out = Output::new(out, control.cancel.clone());
        let mut done = 0;
        for Splice { place, data } in &self.splices {
            out.copy(&mut input, done..place.start)?;
            data.write(&mut out)?;
            done = place.end;
            control.report(done, self.size);
        }
        out.copy(&mut input, done..self.size)?;
        control.report(self.size, self.size);
        out.flush()
    }

    /// Writes into the file itself; only when it [leaves the rest](Self::leaves_the_rest).
    fn overwrite(&self, path: &Path, control: &Control) -> Result<()> {
        let failed = |error| Error::io(format!("cannot write {path:?}"), error);
        let file = File::options().write(true).open(path).map_err(failed)?;
        control.cancel.check()?;
        let new_size = self.new_size();
        // A full disk has to show while nothing is lost yet.
        if let Err(error) = extend(&file, self.size, new_size) {
            file.set_len(self.size).map_err(failed)?;
            return Err(failed(error));
        }
        // From here on it is finished in any case.
        let mut buffered = BufWriter::new(&file);
        let mut out = Output::new(&mut buffered, Cancel::default());
        let mut at_end = None;
        for Splice { place, data } in &self.splices {
            let start = at_end.unwrap_or(place.start);
            out.go_to(start)?;
            data.write(&mut out)?;
            if at_end.is_some() || place.end - place.start != data.len() {
                at_end = Some(start + data.len());
            }
        }
        out.flush()?;
        drop(buffered);
        if new_size < self.size {
            file.set_len(new_size).map_err(failed)?;
        }
        control.report_in(Stage::Writing, self.size, self.size);
        match wait_for(&control.cancel, move || file.sync_all()) {
            Some(result) => result.map_err(failed),
            // The tags are written, and the system goes on bringing them to the disk.
            None => Ok(()),
        }
    }
}

/// Takes the room for a longer file.
fn extend(mut file: &File, old: u64, new: u64) -> io::Result<()> {
    if new > old {
        file.seek(SeekFrom::Start(old))?;
        io::copy(&mut io::repeat(0).take(new - old), &mut file)?;
    }
    Ok(())
}

/// Finds out what has to change in a file.
pub fn plan(source: impl Source, edit: &TagEdit, control: &Control) -> Result<TagPlan> {
    let size = source.size();
    let mut input = Input::new(Box::new(source), control.clone());
    let mut problems = Problems::default();
    let file = Tagged::open(&mut input, Purpose::Whole, &mut problems)?;
    // Whatever stands behind the damage would be lost.
    if let Some(problem) = problems.listed().first()
        && !edit.is_clear
    {
        return Err(Error::damaged(problem.message.clone(), problem.offset.unwrap_or(0)));
    }
    Ok(TagPlan::new(file.edit(&mut input, edit)?, size))
}

/// Changes the tags of a file: in place when they fit or stand at the end, otherwise through a new file that replaces the old one when it is complete. When it is stopped the file is as it was.
pub fn write_file(path: impl AsRef<Path>, edit: &TagEdit, control: &Control) -> Result<()> {
    let path = path.as_ref();
    let plan = plan(FileSource::open(path)?, edit, control)?;
    if plan.is_empty() {
        return Ok(());
    }
    if plan.leaves_the_rest() && plan.changed_bytes() <= MOST_IN_PLACE {
        return plan.overwrite(path, control);
    }
    // The file itself is replaced, not a link to it.
    let target = fs::canonicalize(path).map_err(|error| Error::io(format!("cannot find {path:?}"), error))?;
    let mut name = target.file_name().map(OsString::from).unwrap_or_default();
    name.push(format!(".{}.tmp", std::process::id()));
    let temporary = target.with_file_name(name);
    let created = File::options().write(true).create_new(true).open(&temporary);
    let file = created.map_err(|error| Error::io(format!("cannot create {temporary:?}"), error))?;
    let result = write_new(&plan, &target, &temporary, &file, control);
    if result.is_err() {
        // The first error matters more.
        drop(remove(temporary, file, &control.cancel));
    }
    result
}

fn write_new(plan: &TagPlan, target: &Path, temporary: &Path, file: &File, control: &Control) -> Result<()> {
    let failed = |error| Error::io(format!("cannot replace {target:?}"), error);
    let mut out = SlowFile::new(file, control.cancel.clone()).map_err(failed)?;
    plan.write(FileSource::open(target)?, &mut out, control)?;
    drop(out);
    let written = file.try_clone().map_err(failed)?;
    let synced = wait_for(&control.cancel, move || written.sync_all());
    synced.ok_or_else(Error::cancelled)?.map_err(failed)?;
    control.cancel.check()?;
    // Kept open, because giving back the space of a large file takes a while; other systems do not replace a file that is open.
    let old = cfg!(unix).then(|| File::open(target));
    let replace = || {
        fs::set_permissions(temporary, fs::metadata(target)?.permissions())?;
        fs::rename(temporary, target)
    };
    replace().map_err(failed)?;
    drop_elsewhere(old);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_end_may_get_another_length() {
        const SIZE: u64 = 100;
        let plan = |splices: &[(Range<u64>, usize)]| {
            let splices = splices.iter();
            let splices = splices.map(|(place, len)| Splice::new(place.clone(), vec![1; *len].into()));
            TagPlan::new(splices.collect(), SIZE)
        };
        for (splices, new_size) in [
            (&[(0..10, 10), (90..100, 30)][..], 120),
            (&[(80..90, 5), (90..100, 0)], 85),
            (&[(20..30, 10), (100..100, 7), (100..100, 3)], 110),
        ] {
            let plan = plan(splices);
            assert!(plan.leaves_the_rest() && !plan.is_in_place(), "{splices:?}");
            assert_eq!(plan.new_size(), new_size, "{splices:?}");
        }
        for splices in [
            &[(0..10, 11)][..],
            &[(0..10, 11), (90..100, 30)],
            &[(80..85, 6), (90..100, 9)],
            &[(80..90, 11), (90..99, 9)],
        ] {
            assert!(!plan(splices).leaves_the_rest(), "{splices:?}");
        }
    }
}
