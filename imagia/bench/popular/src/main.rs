//! `imagia-popular [milliseconds per library and case] [words the name of a case must hold...]`: progress on stderr, the table on stdout.

use std::time::Duration;

use imagia_popular::{Result, cases, measure};

const DEFAULT_MILLISECONDS: u64 = 300;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (time, words) = match args.split_first() {
        Some((first, rest)) => match first.parse() {
            Ok(time) => (time, rest),
            Err(_) => (DEFAULT_MILLISECONDS, args.as_slice()),
        },
        None => (DEFAULT_MILLISECONDS, args.as_slice()),
    };
    let mut rows = Vec::new();
    for case in cases::matching(words)? {
        let row = measure::measure(&case, Duration::from_millis(time))?;
        eprintln!("{}", measure::line(&row));
        rows.push(row);
    }
    println!("{}", measure::table(&rows).trim_start());
    Ok(())
}
