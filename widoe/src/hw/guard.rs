//! Keeps a backend whose driver took the process down from doing that again.
//!
//! While a backend is in use, a marker file names it and its driver, and the process holds a lock on the file. A marker that
//! is still there without a lock was left by a process that died: the backend is then blocked until its driver changes or
//! [`BLOCK_LIFETIME`] has passed. A marker with a lock belongs to another running program and is left alone.
//!
//! Nothing is guarded until the program calls [`set_state_dir`].

use std::{
    collections::HashMap,
    fs::{File, TryLockError},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, OnceLock, PoisonError},
    time::{Duration, SystemTime},
};

use crate::hw::Backend;

/// A block ends even when the driver stays the same, as the crash may have had another cause.
pub const BLOCK_LIFETIME: Duration = Duration::from_hours(7 * 24);

/// Switches all hardware off when set to anything but `0`.
pub const NO_HARDWARE_ENV: &str = "WIDOE_NO_HARDWARE";

#[derive(Default)]
struct State {
    dir: Option<PathBuf>,
    /// Markers of processes that died were looked for.
    recovered: bool,
    active: HashMap<Backend, Marker>,
}

/// The file of a backend that this process uses, locked as long as it is open.
struct Marker {
    users: usize,
    path: PathBuf,
    file: Option<File>,
}

fn state() -> MutexGuard<'static, State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    let state = STATE.get_or_init(Mutex::default);
    state.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where markers and blocks are kept, for example in the data directory of the program. It is created when missing.
pub fn set_state_dir(dir: impl Into<PathBuf>) -> io::Result<()> {
    let dir = dir.into();
    std::fs::create_dir_all(&dir)?;
    let mut state = state();
    state.dir = Some(dir);
    state.recovered = false;
    Ok(())
}

fn is_switched_off() -> bool {
    std::env::var_os(NO_HARDWARE_ENV).is_some_and(|value| !value.is_empty() && value != "0")
}

/// Why the backend must not be used, if so.
pub fn blocked(backend: Backend) -> Option<String> {
    if is_switched_off() {
        return Some(format!("{NO_HARDWARE_ENV} is set"));
    }
    let mut state = state();
    let dir = state.dir.clone()?;
    if !state.recovered {
        state.recovered = true;
        block_crashed(&dir);
    }
    let path = block_path(&dir, backend);
    let block = std::fs::read_to_string(&path).ok()?;
    let modified = std::fs::metadata(&path).and_then(|metadata| metadata.modified());
    let age = modified
        .ok()
        .and_then(|modified| SystemTime::now().duration_since(modified).ok())
        .unwrap_or_default();
    let mut lines = block.lines();
    if lines.next() != Some(driver(backend).as_str()) || age > BLOCK_LIFETIME {
        // when it cannot be removed it is found again and judged the same way
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let work = lines.next().unwrap_or("unknown work");
    Some(format!(
        "{backend} took down the process with this driver ({work}); remove {} to try again",
        path.display()
    ))
}

/// Marks the backend as used for `work` until the guard is dropped.
pub(crate) fn enter(backend: Backend, work: &str) -> Guard {
    let mut state = state();
    let Some(dir) = state.dir.clone() else {
        return Guard { backend: None };
    };
    if let Some(marker) = state.active.get_mut(&backend) {
        marker.users += 1;
    } else {
        let path = marker_path(&dir, backend);
        // hardware works without a marker too, only unguarded
        let file = write_locked(&path, &format!("{}\n{work}\n", driver(backend))).ok();
        state.active.insert(backend, Marker { users: 1, path, file });
    }
    Guard { backend: Some(backend) }
}

#[must_use = "the backend counts as used until the guard is dropped"]
pub(crate) struct Guard {
    backend: Option<Backend>,
}

#[cfg(test)]
impl Guard {
    pub(crate) const fn of_nothing() -> Self {
        Self { backend: None }
    }
}

impl Drop for Guard {
    fn drop(&mut self) {
        let Some(backend) = self.backend else { return };
        let mut state = state();
        let Some(marker) = state.active.get_mut(&backend) else {
            return;
        };
        marker.users -= 1;
        if marker.users == 0
            && let Some(marker) = state.active.remove(&backend)
        {
            // emptied while it is locked, because without the lock it would look like a crash to another process
            if let Some(file) = &marker.file {
                let _ = file.set_len(0);
            }
            // Windows removes no file that is open
            drop(marker.file);
            let _ = std::fs::remove_file(marker.path);
        }
    }
}

fn write_locked(path: &Path, content: &str) -> io::Result<File> {
    let mut file = File::create(path)?;
    file.lock()?;
    file.write_all(content.as_bytes())?;
    Ok(file)
}

/// A marker gets its content under the lock and loses it before the lock goes, so an empty one is just being made or
/// removed.
fn is_of_crash(path: &Path) -> bool {
    let Ok(file) = File::open(path) else {
        return false;
    };
    match file.try_lock() {
        Ok(()) => file.metadata().is_ok_and(|metadata| metadata.len() > 0),
        Err(TryLockError::WouldBlock) => false,
        Err(TryLockError::Error(_)) => true,
    }
}

const MARKER_PREFIX: &str = "in-use-";
const SUFFIX: &str = ".txt";

fn marker_path(dir: &Path, backend: Backend) -> PathBuf {
    dir.join(format!(
        "{MARKER_PREFIX}{}-{}{SUFFIX}",
        backend.name(),
        std::process::id()
    ))
}

fn block_path(dir: &Path, backend: Backend) -> PathBuf {
    dir.join(format!("blocked-{}{SUFFIX}", backend.name()))
}

/// Turns the markers of processes that died into blocks.
fn block_crashed(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((backend, _process)) = name
            .strip_prefix(MARKER_PREFIX)
            .and_then(|rest| rest.strip_suffix(SUFFIX))
            .and_then(|rest| rest.split_once('-'))
        else {
            continue;
        };
        let Some(backend) = Backend::from_name(backend) else {
            continue;
        };
        if is_of_crash(&entry.path()) && std::fs::rename(entry.path(), block_path(dir, backend)).is_err() {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

/// What tells the installed driver from an older or newer one, found without loading it.
fn driver(backend: Backend) -> String {
    let mut parts = vec![std::env::consts::OS.to_owned()];
    match backend {
        Backend::VaApi => {
            if let Ok(release) = std::fs::read_to_string("/proc/sys/kernel/osrelease") {
                parts.push(release.trim().to_owned());
            }
            parts.extend(drivers_of_libva());
        }
        Backend::Nvidia => {
            if let Ok(version) = std::fs::read_to_string("/sys/module/nvidia/version") {
                parts.push(version.trim().to_owned());
            }
            if let Some(system) = std::env::var_os("SystemRoot") {
                const LIBRARY: &str = "nvcuvid.dll";
                parts.push(stamp(&Path::new(&system).join("System32").join(LIBRARY), LIBRARY));
            }
        }
        Backend::VideoToolbox => {
            const VERSION: &str = "SystemVersion.plist";
            parts.push(stamp(&Path::new("/System/Library/CoreServices").join(VERSION), VERSION));
        }
        Backend::D3d11 | Backend::MediaFoundation => {
            // every driver has a directory of its own here, and an update makes a new one
            const DRIVERS: &str = "System32/DriverStore/FileRepository";
            if let Some(system) = std::env::var_os("SystemRoot") {
                parts.push(stamp(&Path::new(&system).join(DRIVERS), DRIVERS));
            }
        }
    }
    parts.join(";")
}

fn drivers_of_libva() -> Vec<String> {
    const DIRECTORIES: [&str; 4] = [
        "/usr/lib/x86_64-linux-gnu/dri",
        "/usr/lib64/dri",
        "/usr/lib/dri",
        "/usr/local/lib/dri",
    ];
    const DRIVER_SUFFIX: &str = "_drv_video.so";
    let chosen = std::env::var_os("LIBVA_DRIVERS_PATH");
    let chosen = chosen.iter().flat_map(std::env::split_paths);
    let mut stamps = Vec::new();
    for directory in chosen.chain(DIRECTORIES.map(PathBuf::from)) {
        let Ok(entries) = std::fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(DRIVER_SUFFIX) {
                stamps.push(stamp(&entry.path(), &name));
            }
        }
    }
    stamps.sort();
    stamps
}

fn stamp(path: &Path, name: &str) -> String {
    let Ok(metadata) = std::fs::metadata(path) else {
        return format!("{name}:-");
    };
    let since = metadata.modified().ok().and_then(|time| {
        let since = time.duration_since(SystemTime::UNIX_EPOCH);
        since.ok()
    });
    format!("{name}:{}:{}", metadata.len(), since.map_or(0, |since| since.as_secs()))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One test, as the state belongs to the whole process.
    #[test]
    fn a_marker_left_behind_blocks_for_some_time() {
        const BACKEND: Backend = Backend::VaApi;
        let dir = std::env::temp_dir().join(format!("widoe-guard-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        set_state_dir(&dir).unwrap();
        assert_eq!(blocked(BACKEND), None);

        let marker = marker_path(&dir, BACKEND);
        let block = block_path(&dir, BACKEND);
        let guards = [enter(BACKEND, "decoding"), enter(BACKEND, "decoding")];
        assert!(marker.exists());
        for guard in guards {
            assert!(marker.exists(), "somebody still uses it");
            drop(guard);
        }
        assert!(!marker.exists());

        std::fs::write(&marker, format!("{}\ndecoding\n", driver(BACKEND))).unwrap();
        set_state_dir(&dir).unwrap();
        assert!(blocked(BACKEND).is_some_and(|reason| reason.contains("decoding")));
        assert!(!marker.exists() && block.exists());

        std::fs::write(&block, "an older driver\ndecoding\n").unwrap();
        assert_eq!(blocked(BACKEND), None, "a new driver gets another chance");
        assert!(!block.exists());

        let block_since = |age: Duration| {
            std::fs::write(&block, format!("{}\ndecoding\n", driver(BACKEND))).unwrap();
            let file = File::options().write(true).open(&block).unwrap();
            file.set_modified(SystemTime::now() - age).unwrap();
        };
        block_since(BLOCK_LIFETIME / 2);
        assert!(blocked(BACKEND).is_some());
        block_since(BLOCK_LIFETIME + Duration::from_secs(60));
        assert_eq!(blocked(BACKEND), None);

        // another program that runs, and then one that died
        let other = dir.join("in-use-vaapi-1.txt");
        let content = format!("{}\ndecoding\n", driver(BACKEND));
        let held = write_locked(&other, &content).unwrap();
        set_state_dir(&dir).unwrap();
        assert_eq!(blocked(BACKEND), None);
        drop(held);
        set_state_dir(&dir).unwrap();
        assert!(blocked(BACKEND).is_some());
        std::fs::remove_file(&block).unwrap();

        // one that is just being made
        File::create(&other).unwrap();
        set_state_dir(&dir).unwrap();
        assert_eq!(blocked(BACKEND), None);
        state().dir = None;
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
