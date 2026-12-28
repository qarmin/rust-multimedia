"""Prints the tables of AC-3 from the text of ETSI TS 102 366 (`pdftotext -layout`): `tables` gives `src/codecs/ac3/tables.rs`, `vectors` gives `src/codecs/ac3/vectors.rs`."""

import re
import sys
from collections.abc import Callable
from pathlib import Path

LINE_WIDTH = 116
BANDS = 50
SAMPLE_RATES = 3
VALUES = 6
VECTOR_BITS = (2, 3, 4, 5, 7, 8, 9)
FIRST_REMAPPED, LAST_REMAPPED = 8, 19
HALF, WHOLE = 1 << 15, 1 << 16


def table(lines: list[str], number: str, end: str) -> list[list[int]]:
    """Rows of numbers between the caption of a table and the next thing."""
    start = max(place for place, line in enumerate(lines) if re.match(rf"\s*Table {re.escape(number)}: ", line))
    rows = []
    for line in lines[start + 1 :]:
        if re.match(end, line.strip()):
            break
        cells = line.replace("\u00d7", "x").replace("N/A", "0").split()
        if cells and all(re.fullmatch(r"0x[0-9a-f]+|\d+", cell) for cell in cells):
            rows.append([int(cell, 0) for cell in cells])
    return rows


def in_columns(rows: list[list[int]], width: int) -> dict[int, list[int]]:
    """Joins tables that are printed in two columns, each beginning with a number."""
    halves = [row[start : start + width] for row in rows for start in range(0, len(row), width)]
    return {half[0]: half[1:] for half in halves}


def signed(value: int) -> int:
    return value - WHOLE if value >= HALF else value


def expect(found: int, wanted: int, what: str) -> None:
    if found != wanted:
        sys.exit(f"{what}: {found} rows instead of {wanted}")


def wrapped(items: list[str]) -> str:
    text, line = "", "   "
    for item in items:
        if len(line) + len(item) + 2 > LINE_WIDTH:
            text += line + "\n"
            line = "   "
        line += f" {item},"
    return text + line + "\n"


def constant(name: str, doc: str, kind: str, items: list[str]) -> None:
    print(f"/// {doc}\npub(super) const {name}: {kind} = [\n{wrapped(items)}];\n")


def print_tables(lines: list[str]) -> None:
    print("//! Tables 6.14 to 6.16, E.2.1 and E.2.6 of ETSI TS 102 366, written by `scripts/ac3_tables.py`.\n")
    text = "\n".join(lines[max(place for place, line in enumerate(lines) if "Table 6.14:" in line) :])
    sums = [[int(value, 16) for value in re.findall(r"0\u00d7([0-9a-f]{4})", line)] for line in text.splitlines()[:40]]
    values = [value for row in sums for value in row]
    last = max(place for place, value in enumerate(values[:256]) if value) + 1
    constant(
        "SUMS",
        "What is added to the larger of two levels for their sum, by half of their difference. It is 0 for all others.",
        f"[u8; {last}]",
        [str(value) for value in values[:last]],
    )
    hearing = in_columns(table(lines, "6.15", "Table 6.16"), 1 + SAMPLE_RATES)
    expect(len(hearing), BANDS, "thresholds of hearing")
    rows = ["[" + ", ".join(str(hearing[band][rate]) for band in range(BANDS)) + "]" for rate in range(SAMPLE_RATES)]
    constant(
        "HEARING", "Threshold of hearing for each sample rate and band.", f"[[i32; {BANDS}]; {SAMPLE_RATES}]", rows
    )
    for name, number, doc in (
        ("QUANTIZERS", "6.16", "Quantizer by the distance of a line from the mask."),
        ("FINE_QUANTIZERS", "E.2.1", "The same for the adaptive hybrid transform."),
    ):
        found = in_columns(table(lines, number, "Table "), 2)
        expect(len(found), 64, name)
        constant(name, doc, "[u8; 64]", [str(found[place][0]) for place in range(64)])
    print_remapping(lines)


def print_remapping(lines: list[str]) -> None:
    start = max(place for place, line in enumerate(lines) if "Table E.2.6:" in line)
    rows = [
        [signed(int(value, 16)) for value in re.findall(r"0x([0-9a-f]{4})", line.replace("N/A", "0x0000"))]
        for line in lines[start : start + 50]
    ]
    rows = [row for row in rows if len(row) == VALUES]
    expect(len(rows), 2 * (LAST_REMAPPED - FIRST_REMAPPED + 1), "constants of remapping")
    last = 16
    items = []
    for quantizer in range(FIRST_REMAPPED, last + 1):
        above, below = rows[2 * (quantizer - FIRST_REMAPPED) :][:2]
        gains = [f"[{above[place]}, {above[place + 1]}, {below[place + 1]}]" for place in (2, 4)]
        items.append(f"[{', '.join(gains)}]")
    constant(
        "REMAPPING",
        "For quantizers 8 to 16 and the gains 2 and 4: slope and shift of large values, the last for negative ones, in units of 2^-15.",
        f"[[[i16; 3]; 2]; {last - FIRST_REMAPPED + 1}]",
        items,
    )


def print_vectors(lines: list[str]) -> None:
    print(
        "//! Tables E.3.1 to E.3.7 of ETSI TS 102 366, written by `scripts/ac3_tables.py`: six values for each code.\n"
    )
    for quantizer, bits in enumerate(VECTOR_BITS, 1):
        rows = {row[0]: row[1:] for row in table(lines, f"E.3.{quantizer}", "Table |Annex ") if len(row) == VALUES + 1}
        expect(len(rows), 1 << bits, f"vectors {quantizer}")
        items = ["[" + ", ".join(str(signed(value)) for value in rows[code]) + "]" for code in range(1 << bits)]
        constant(f"VECTORS_{quantizer}", f"Codes of {bits} bits.", f"[[i16; {VALUES}]; {1 << bits}]", items)


PRINTERS: dict[str, Callable[[list[str]], None]] = {"tables": print_tables, "vectors": print_vectors}


def main() -> None:
    if len(sys.argv) != 3 or sys.argv[1] not in PRINTERS:
        sys.exit("usage: ac3_tables.py tables|vectors TEXT")
    PRINTERS[sys.argv[1]](Path(sys.argv[2]).read_text(encoding="utf-8").splitlines())


if __name__ == "__main__":
    main()
