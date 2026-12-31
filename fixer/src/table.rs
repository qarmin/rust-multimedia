//! The table of before and after, as aligned text and as Markdown.

use std::fmt::Write as _;

const HEADER: [&str; 8] = [
    "damage",
    "before",
    "of original",
    "repair",
    "after",
    "of original",
    "verdict",
    "ms",
];

pub struct Row {
    pub cells: [String; 8],
}

pub fn text(rows: &[Row]) -> String {
    let mut widths = HEADER.map(str::len);
    for row in rows {
        for (width, cell) in widths.iter_mut().zip(&row.cells) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut out = String::new();
    let mut line = |cells: &[String; 8]| {
        let padded: Vec<String> = cells
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:<width$}"))
            .collect();
        let _written = writeln!(out, "{}", padded.join("  ").trim_end());
    };
    line(&HEADER.map(str::to_owned));
    for row in rows {
        line(&row.cells);
    }
    out
}

pub fn markdown(rows: &[Row]) -> String {
    let mut out = format!(
        "| {} |\n|{}|\n",
        HEADER.join(" | "),
        vec!["---"; HEADER.len()].join("|")
    );
    for row in rows {
        let _written = writeln!(out, "| {} |", row.cells.join(" | "));
    }
    out
}

pub fn percent(part: u64, whole: u64) -> String {
    if whole == 0 {
        return "-".to_owned();
    }
    format!("{:.0}%", part as f64 * 100.0 / whole as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn percent_handles_zero() {
        assert_eq!(percent(1, 0), "-");
        assert_eq!(percent(1, 2), "50%");
    }

    #[test]
    fn columns_line_up() {
        let row = Row {
            cells: ["CUT1", "a", "1%", "b", "c", "1%", "same", "5"].map(str::to_owned),
        };
        let text = text(&[row]);
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(
            lines.first().and_then(|line| line.find("before")),
            lines.get(1).and_then(|line| line.find('a'))
        );
    }
}
