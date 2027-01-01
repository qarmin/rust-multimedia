//! Runs `mmfix worker` for one file in a process of its own, with a time limit and a log of everything it said.

use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{health::Health, how::How, kind::Kind, repair::CopyResult};

const POLL: Duration = Duration::from_millis(50);

#[derive(Debug)]
pub struct Ran {
    /// The worker tells it before it repairs, so it is known when the repair hangs or dies.
    pub before: Option<Health>,
    pub end: End,
}

#[derive(Debug)]
pub enum End {
    Done(Box<CopyResult>),
    TimedOut,
    /// Died or printed nothing that can be read; the text says how.
    Died(String),
}

pub struct Job<'a> {
    pub kind: Kind,
    pub file: &'a Path,
    pub output_dir: &'a Path,
    pub log: &'a Path,
    /// Digests of the pictures of the original.
    pub pictures: Option<&'a Path>,
    pub how: &'a How,
    pub timeout: Duration,
}

pub fn run(job: &Job<'_>) -> (Ran, Duration) {
    let started = Instant::now();
    let ran = spawn(job).unwrap_or_else(|error| Ran {
        before: None,
        end: End::Died(error),
    });
    (ran, started.elapsed())
}

fn spawn(job: &Job<'_>) -> Result<Ran, String> {
    let program = std::env::current_exe().map_err(|error| format!("cannot find myself: {error}"))?;
    if let Some(folder) = job.log.parent() {
        fs::create_dir_all(folder).map_err(|error| error.to_string())?;
    }
    let log = File::create(job.log).map_err(|error| format!("{}: {error}", job.log.display()))?;
    let mut command = Command::new(program);
    if let Some(pictures) = job.pictures {
        command.arg("worker").arg("--pictures").arg(pictures);
    } else {
        command.arg("worker");
    }
    let mut child = command
        .arg("--kind")
        .arg(job.kind.name())
        .arg("--output-dir")
        .arg(job.output_dir)
        .args(job.how.arguments())
        .arg(job.file)
        .env("RUST_BACKTRACE", "full")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(log)
        .spawn()
        .map_err(|error| format!("cannot start the worker: {error}"))?;
    let mut stdout = child.stdout.take().ok_or("no standard output of the worker")?;
    let reader = thread::spawn(move || {
        let mut text = String::new();
        let _incomplete_is_judged_later = stdout.read_to_string(&mut text);
        text
    });
    let deadline = Instant::now() + job.timeout;
    let status = loop {
        match child.try_wait().map_err(|error| error.to_string())? {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _already_gone = child.kill();
                let _reaped = child.wait();
                let text = reader.join().unwrap_or_default();
                return Ok(Ran {
                    before: first_line(&text),
                    end: End::TimedOut,
                });
            }
            None => thread::sleep(POLL),
        }
    };
    let text = reader
        .join()
        .map_err(|_panic| "the reader of the worker panicked".to_owned())?;
    let before = first_line(&text);
    let result = text
        .lines()
        .nth(1)
        .and_then(|line| serde_json::from_str::<CopyResult>(line).ok());
    let end = match result {
        Some(result) if status.success() => End::Done(Box::new(result)),
        _ => End::Died(describe_exit(status, job.log)),
    };
    Ok(Ran { before, end })
}

fn first_line(text: &str) -> Option<Health> {
    serde_json::from_str(text.lines().next()?).ok()
}

fn describe_exit(status: std::process::ExitStatus, log: &Path) -> String {
    let how = status.code().map_or_else(
        || "killed by a signal (no memory left?)".to_owned(),
        |code| format!("exit code {code}"),
    );
    let last = last_line(log).map(|line| format!(": {line}")).unwrap_or_default();
    format!("{how}{last}")
}

/// The panic message, when there is one, is the most useful line of a log.
fn last_line(log: &Path) -> Option<String> {
    let text = fs::read_to_string(log).ok()?;
    let panic = text.lines().find(|line| line.contains("panicked at"));
    let line = panic.or_else(|| text.lines().rev().find(|line| !line.trim().is_empty()))?;
    Some(line.trim().to_owned())
}

pub fn log_path(directory: &Path, name: &str) -> PathBuf {
    directory.join("logs").join(format!("{name}.log"))
}
