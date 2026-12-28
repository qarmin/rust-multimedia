//! Works on several files at the same time and prints the results in the order of the files.

use std::{
    error::Error,
    ffi::OsString,
    fs,
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

use serde_json::json;

use crate::{
    status::{self, Status},
    stop,
};

/// A result that can be shown to the user.
pub(crate) trait Show: Send {
    fn status(&self) -> Status;
    /// Nothing is printed for null.
    fn to_json(&self, path: &Path) -> serde_json::Value;
    fn write_text(&self, out: &mut dyn Write, path: &Path) -> io::Result<()>;

    fn write_json(&self, out: &mut dyn Write, path: &Path) -> io::Result<()> {
        let shown = self.to_json(path);
        if shown.is_null() {
            Ok(())
        } else {
            writeln!(out, "{shown}")
        }
    }
}

/// Calls `work` for every file, by default with one thread for each core.
pub(crate) fn for_each<T: Show>(
    files: &[PathBuf],
    threads: Option<NonZeroUsize>,
    json: bool,
    work: impl Fn(&Path) -> audia::Result<T> + Sync,
) -> Result<Status, Box<dyn Error>> {
    for_each_numbered(files, threads, json, |_, path| work(path))
}

/// The same for work that has to know which one of the files it is.
pub(crate) fn for_each_numbered<T: Show>(
    files: &[PathBuf],
    threads: Option<NonZeroUsize>,
    json: bool,
    work: impl Fn(usize, &Path) -> audia::Result<T> + Sync,
) -> Result<Status, Box<dyn Error>> {
    let threads = threads.or_else(|| thread::available_parallelism().ok());
    let threads = threads.map_or(1, NonZeroUsize::get).min(files.len());
    let next = AtomicUsize::new(0);
    let (sender, receiver) = mpsc::channel();
    thread::scope(|scope| {
        for _ in 0..threads {
            let (sender, next, work) = (sender.clone(), &next, &work);
            scope.spawn(move || {
                while !stop::is_requested()
                    && let index = next.fetch_add(1, Ordering::Relaxed)
                    && let Some(path) = files.get(index)
                {
                    if sender.send((index, work(index, path))).is_err() {
                        break;
                    }
                }
            });
        }
        drop(sender);
        print_in_order(files, json, receiver)
    })
}

/// Prints every result as soon as all files before it are done. Files that were stopped have none.
fn print_in_order<T: Show>(
    files: &[PathBuf],
    json: bool,
    results: mpsc::Receiver<(usize, audia::Result<T>)>,
) -> Result<Status, Box<dyn Error>> {
    let mut out = io::stdout().lock();
    let mut status = Status::Good;
    let mut waiting: Vec<_> = files.iter().map(|_| None).collect();
    let mut printed = 0;
    for (index, result) in results {
        if let Some(place) = waiting.get_mut(index) {
            *place = Some(result);
        }
        while let Some(result) = waiting.get_mut(printed).and_then(Option::take)
            && let Some(path) = files.get(printed)
        {
            printed += 1;
            if matches!(&result, Err(error) if stop::is_cancelled(error)) {
                continue;
            }
            status = status.and(match &result {
                Ok(shown) => shown.status(),
                Err(error) => status::of_error(error),
            });
            match result {
                Ok(shown) if json => shown.write_json(&mut out, path)?,
                Ok(shown) => shown.write_text(&mut out, path)?,
                Err(error) if json => {
                    writeln!(out, "{}", json!({ "path": path, "error": status::describe(&error) }))?;
                }
                Err(error) => writeln!(out, "{}: {}", path.display(), status::describe(&error))?,
            }
        }
    }
    stop::check()?;
    Ok(status)
}

pub(crate) fn parse_seconds(text: &str) -> Result<Duration, Box<dyn Error + Send + Sync>> {
    Ok(Duration::try_from_secs_f64(text.parse()?)?)
}

pub(crate) fn is_same_file(first: &Path, second: &Path) -> bool {
    matches!((first.canonicalize(), second.canonicalize()), (Ok(first), Ok(second)) if first == second)
}

/// Keeps an older file until the new one is complete. `make` gets the name to write to.
pub(crate) fn replace<T>(
    target: &Path,
    make: impl FnOnce(&Path) -> audia::Result<T>,
    is_written: impl FnOnce(&T) -> bool,
) -> audia::Result<T> {
    let mut name = target.file_name().map(OsString::from).unwrap_or_default();
    name.push(format!(".{}.tmp", std::process::id()));
    let temporary = target.with_file_name(name);
    let made = make(&temporary)?;
    if is_written(&made) {
        fs::rename(&temporary, target).map_err(|error| {
            // The first error matters more.
            drop(fs::remove_file(&temporary));
            audia::Error::io(format!("cannot rename {temporary:?} to {target:?}"), error)
        })?;
    }
    Ok(made)
}
