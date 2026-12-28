"""Prints `src/codecs/opus/silk/tables.rs` from the text of RFC 6716, whose tables 4 to 53 it reads. Only the text is used, never the code in appendix A."""

import re
import sys
from pathlib import Path

Rows = list[list[str]]
LINE_WIDTH = 116


def without_pages(text: str) -> list[str]:
    body = text[: text.rindex("\nAppendix A.  Reference Implementation")]
    is_page = re.compile(r"^(Valin, et al\.|RFC 6716 )")
    return [line for line in body.replace("\f", "").splitlines() if line.strip() and not is_page.match(line)]


def rows_above(lines: list[str], number: int) -> Rows:
    """Rows of a table, joined where a cell takes several lines."""
    caption = next(place for place, line in enumerate(lines) if re.match(rf"\s+Table {number}: ", line))
    rows: Rows = []
    borders = 0
    for line in reversed(lines[:caption]):
        text = line.strip()
        if text.startswith("+"):
            borders += 1
        elif text.startswith("|"):
            if borders == 1:
                rows.append([cell.strip() for cell in text.strip("|").split("|")])
        elif borders:
            break
        if borders == 2:
            break
    return rows[::-1]


def pdfs(lines: list[str], number: int) -> list[list[int]]:
    """Every list of probabilities of a table."""
    columns = ["".join(cells) for cells in zip(*rows_above(lines, number), strict=True)]
    text = " ".join(columns)
    found = [
        ([int(value) for value in values.split(",")], int(total))
        for values, total in re.findall(r"\{([^}]*)\}/(\d+)", text)
    ]
    for values, total in found:
        if sum(values) != total:
            sys.exit(f"table {number}: {values} does not add up to {total}")
    return [values for values, _ in found]


def numbers(lines: list[str], number: int) -> list[list[int]]:
    """Columns behind the first one, as rows of numbers."""
    return [[int(value) for cell in row[1:] for value in cell.split()] for row in rows_above(lines, number) if row[0]]


def letters(lines: list[str], number: int) -> list[str]:
    rows = [row[1].replace(" ", "") for row in rows_above(lines, number)]
    return [row for row in rows if row.isalpha()]


def show(values: list[int]) -> str:
    return "[" + ", ".join(str(value) for value in values) + "]"


def wrapped(items: list[str]) -> str:
    text = ""
    line = "   "
    for item in items:
        if len(line) + len(item) + 2 > LINE_WIDTH:
            text += line + "\n"
            line = "   "
        line += f" {item},"
    return text + line + "\n"


def constant(name: str, doc: str, kind: str, items: list[str]) -> None:
    print(f"/// {doc}\npub(super) const {name}: {kind} = [\n{wrapped(items)}];\n")


def lists(name: str, doc: str, tables: list[list[int]]) -> None:
    constant(name, doc, f"[&[u8]; {len(tables)}]", ["&" + show(table) for table in tables])


def grid(name: str, doc: str, kind: str, table: list[list[int]]) -> None:
    constant(name, doc, f"[[{kind}; {len(table[0])}]; {len(table)}]", [show(row) for row in table])


def row(name: str, doc: str, kind: str, values: list[int]) -> None:
    constant(name, doc, f"[{kind}; {len(values)}]", [str(value) for value in values])


def words(name: str, doc: str, table: list[str]) -> None:
    constant(name, doc, f"[&[u8; {len(table[0])}]; {len(table)}]", [f'b"{word}"' for word in table])


def column(table: list[list[int]], place: int) -> list[int]:
    return [entry[place] for entry in table if place < len(entry)]


def main() -> None:
    lines = without_pages(Path(sys.argv[1]).read_text(encoding="utf-8"))
    print(
        "//! Tables 4 to 53 of RFC 6716, written by `scripts/opus_tables.py`. Lists of `u8` are frequencies out of 256.\n"
    )
    lists("COPY_FLAGS", "Which frames have copies of earlier ones, for two and three frames.", pdfs(lines, 4))
    lists("STEREO_WEIGHTS", "The three stages of the weights for predicting the side channel.", pdfs(lines, 6))
    row("WEIGHTS", "Weights with 13 bits behind the point.", "i32", column(numbers(lines, 7), 0))
    lists("MID_ONLY", "Whether there is no side channel.", pdfs(lines, 8))
    lists("FRAME_TYPES", "Kind of frame, for inactive and active ones.", pdfs(lines, 9))
    lists("GAIN_HIGH", "Upper bits of a gain, by the kind of signal.", pdfs(lines, 11))
    lists("GAIN_CHANGE", "Change of a gain.", pdfs(lines, 13))
    lists(
        "LSF_FIRST",
        "First stage of the line spectral frequencies: narrow, narrow and voiced, wide, wide and voiced.",
        pdfs(lines, 14),
    )
    lists("LSF_SECOND_NARROW", "Second stage, books a to h.", pdfs(lines, 15))
    lists("LSF_SECOND_WIDE", "Second stage, books i to p.", pdfs(lines, 16))
    words("LSF_BOOKS_NARROW", "Book of each coefficient, by the first stage.", letters(lines, 17))
    words("LSF_BOOKS_WIDE", "Book of each coefficient, by the first stage.", letters(lines, 18))
    lists("LSF_EXTENSION", "What is added to the largest values of the second stage.", pdfs(lines, 19))
    weights = numbers(lines, 20)
    print("/// How much of the next coefficient is added to each one, lists A to D.")
    print("pub(super) const LSF_PREDICTION: [&[u8]; 4] = [")
    for place in range(4):
        # the last six rows have only the columns C and D
        values = [entry[place if len(entry) == 4 else place - 2] for entry in weights if len(entry) == 4 or place > 1]
        print(f"    &{show(values)},")
    print("];\n")
    words("LSF_WEIGHTS_NARROW", "List of each coefficient, by the first stage.", letters(lines, 21))
    words("LSF_WEIGHTS_WIDE", "List of each coefficient, by the first stage.", letters(lines, 22))
    grid(
        "LSF_VECTORS_NARROW", "Frequencies of the first stage, with 8 bits behind the point.", "u8", numbers(lines, 23)
    )
    grid("LSF_VECTORS_WIDE", "Frequencies of the first stage, with 8 bits behind the point.", "u8", numbers(lines, 24))
    spacing = numbers(lines, 25)
    narrow = [entry[0] for entry in spacing if len(entry) == 2]
    # the last space of narrow frames stands next to one of the wide ones
    row("LSF_SPACE_NARROW", "Smallest distances of neighbours, with 15 bits behind the point.", "i32", narrow)
    row(
        "LSF_SPACE_WIDE",
        "Smallest distances of neighbours, with 15 bits behind the point.",
        "i32",
        [entry[-1] for entry in spacing],
    )
    lists("LSF_BLEND", "Share of the new frequencies in the first half of a frame, in quarters.", pdfs(lines, 26))
    order = numbers(lines, 27)
    row(
        "LSF_ORDER_NARROW",
        "Order in which the frequencies are multiplied.",
        "usize",
        [entry[0] for entry in order if len(entry) == 2],
    )
    row("LSF_ORDER_WIDE", "Order in which the frequencies are multiplied.", "usize", [entry[-1] for entry in order])
    row(
        "COSINE",
        "Half a period of the cosine, with 12 bits behind the point.",
        "i32",
        [value for entry in numbers(lines, 28) for value in entry],
    )
    lists("LAG_HIGH", "Upper part of the pitch lag.", pdfs(lines, 29))
    lists("LAG_LOW", "Lower part of the pitch lag, by the bandwidth.", pdfs(lines, 30))
    lists("LAG_CHANGE", "Change of the pitch lag.", pdfs(lines, 31))
    lists("CONTOUR", "Contour of the pitch: narrow of 10 and 20 ms, wider of 10 and 20 ms.", pdfs(lines, 32))
    for table, name in [(33, "NARROW_SHORT"), (34, "NARROW_LONG"), (35, "WIDER_SHORT"), (36, "WIDER_LONG")]:
        grid(f"CONTOURS_{name}", "Change of the lag in each subframe.", "i8", numbers(lines, table))
    lists("PERIODICITY", "Which filters the long term prediction uses.", pdfs(lines, 37))
    lists("FILTER", "Filter of the long term prediction, by the periodicity.", pdfs(lines, 38))
    for table in range(3):
        grid(
            f"FILTERS_{table}",
            "Filters of the long term prediction, with 7 bits behind the point.",
            "i8",
            numbers(lines, 39 + table),
        )
    lists("FILTER_SCALE", "Weakening of the long term prediction.", pdfs(lines, 42))
    lists("RATE", "Rate level, for frames that are not voiced and voiced ones.", pdfs(lines, 45))
    lists("PULSES", "Pulses of a block, by the rate level.", pdfs(lines, 46))
    for table, size in [(47, 16), (48, 8), (49, 4), (50, 2)]:
        lists(f"SPLIT_{size}", f"Pulses in the first half of {size} samples, by their number.", pdfs(lines, table))
    lists("LOW_BIT", "Bits below the pulses.", pdfs(lines, 51))
    signs = [list(pdf) for pdf in pdfs(lines, 52)]
    lists("SIGNS", "Signs, for each kind of frame by the number of pulses, up to 6.", signs)
    row(
        "OFFSETS",
        "Offset of the excitation with 23 bits behind the point, by the kind of frame.",
        "i32",
        [int(entry[-1]) for entry in rows_above(lines, 53) if entry[-1].isdigit()],
    )


if __name__ == "__main__":
    main()
