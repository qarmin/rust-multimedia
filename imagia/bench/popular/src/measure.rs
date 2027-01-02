//! Times the libraries of a case in turns, so that a change of the clock speed meets all of them alike.

use std::{
    fmt::Write as _,
    hint::black_box,
    time::{Duration, Instant},
};

use crate::{
    Result,
    cases::{Case, OURS, Work},
};

const MIN_ROUNDS: usize = 3;

pub struct Timing {
    pub library: &'static str,
    /// Milliseconds.
    pub best: f64,
    pub median: f64,
    pub bytes: usize,
}

pub struct Row {
    pub name: String,
    pub encodes: bool,
    pub timings: Vec<Timing>,
}

impl Row {
    fn of(&self, library: &str) -> Option<&Timing> {
        self.timings.iter().find(|t| t.library == library)
    }

    fn fastest_rival(&self) -> Option<&Timing> {
        self.timings
            .iter()
            .filter(|t| t.library != OURS)
            .min_by(|a, b| a.best.total_cmp(&b.best))
    }
}

/// Runs all libraries one after the other until `per_library` has passed for each of them on average.
pub fn measure(case: &Case, per_library: Duration) -> Result<Row> {
    let mut times = vec![Vec::new(); case.runs.len()];
    let mut bytes = vec![0; case.runs.len()];
    for (slot, (_, run)) in case.runs.iter().enumerate() {
        bytes[slot] = run()?.len();
    }
    let started = Instant::now();
    while times[0].len() < MIN_ROUNDS || started.elapsed() < per_library * case.runs.len() as u32 {
        for (slot, (_, run)) in case.runs.iter().enumerate() {
            let start = Instant::now();
            black_box(run()?);
            times[slot].push(start.elapsed().as_secs_f64() * 1000.0);
        }
    }
    let timings = case
        .runs
        .iter()
        .zip(times)
        .zip(bytes)
        .map(|(((library, _), mut times), bytes)| {
            times.sort_by(f64::total_cmp);
            Timing {
                library,
                best: times[0],
                median: times[times.len() / 2],
                bytes,
            }
        })
        .collect();
    Ok(Row {
        name: case.name.clone(),
        encodes: matches!(case.work, Work::Encode { .. }),
        timings,
    })
}

/// One line for the terminal while the measurement runs.
pub fn line(row: &Row) -> String {
    let mut out = format!("{:<62}", row.name);
    for t in &row.timings {
        let _ = write!(out, " {} {:.3} ({:.3})", t.library, t.best, t.median);
        if row.encodes {
            let _ = write!(out, " [{} KB]", t.bytes / 1000);
        }
    }
    out
}

/// Markdown: milliseconds of the best run, and how many times as fast as the fastest other library imagia is.
pub fn table(rows: &[Row]) -> String {
    let mut groups: Vec<(&str, Vec<(&str, &Row)>)> = Vec::new();
    for row in rows {
        let (name, rest) = row.name.split_once(" | ").unwrap_or(("", &row.name));
        match groups.iter_mut().find(|(other, _)| *other == name) {
            Some((_, members)) => members.push((rest, row)),
            None => groups.push((name, vec![(rest, row)])),
        }
    }
    groups.iter().map(|(name, members)| table_of(name, members)).collect()
}

fn table_of(name: &str, rows: &[(&str, &Row)]) -> String {
    let mut columns: Vec<&str> = Vec::new();
    for timing in rows.iter().flat_map(|(_, row)| &row.timings) {
        if !columns.contains(&timing.library) {
            columns.push(timing.library);
        }
    }
    let mut out = format!("\n## {name}\n\n| picture | size |");
    let mut rule = "|---|---|".to_owned();
    for library in &columns {
        let _ = write!(out, " {library} |");
        rule.push_str("---|");
    }
    let _ = write!(out, " imagia is faster by |\n{rule}---|\n");
    for (rest, row) in rows {
        let _ = write!(out, "| {rest} |");
        for &library in &columns {
            let Some(t) = row.of(library) else {
                out.push_str(" - |");
                continue;
            };
            let _ = write!(out, " {:.2}", t.best);
            if row.encodes {
                let _ = write!(out, " ({} KB)", t.bytes / 1000);
            }
            out.push_str(" |");
        }
        let ratio = row
            .of(OURS)
            .zip(row.fastest_rival())
            .map_or(f64::NAN, |(ours, rival)| rival.best / ours.best);
        let _ = writeln!(out, " {ratio:.2} |");
    }
    out
}
