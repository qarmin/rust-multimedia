#!/usr/bin/env python3
"""Write the tables of H.264 as Rust from the text of ITU-T H.264 of 2021 (pdftotext -layout).

usage: h264_tables.py SPECIFICATION.txt

Writes the files in src/decoders/h264/tables and src/encoders/h264/tables.
"""

import re
import sys
from collections.abc import Iterable, Sequence
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CONTEXTS = 1024
# contexts of frames in 4:2:0, all that the encoder uses
ENCODER_CONTEXTS = 460
SLICE_KINDS = 4
# ctxIdx of end_of_slice_flag, whose state never changes
TERMINATE = 276
# m of table 9-14: the cells are wrapped in the text, so these were read from the page
M_OF_TABLE_9_14 = (
    (18, 9, 29, 26, 16, 9, -46, -20, 1, -13, -11, 1, -6, -17, -6, 9),
    (26, 19, 40, 57, 41, 26, -45, -15, -4, -6, -13, 5, 6, -13, 0, 8),
    (20, 20, 29, 54, 37, 12, -32, -22, -2, -4, -24, 5, -6, -14, -6, 4),
)
GENERATED = "Generated from the text of the recommendation by `scripts/h264_tables.py`."
SMALL_COLUMNS = 16
CONTEXT_COLUMNS = 16

Codes = list[str]


def require(condition: bool, what: str) -> None:
    if not condition:
        sys.exit(f"cannot read {what}")


def numbers(line: str) -> list[int]:
    return [int(number) for number in re.findall(r"-?\d+", line)]


def cells(line: str) -> list[str]:
    return [cell.replace(" ", "") for cell in re.split(r"\s{2,}", line.strip())]


class Text:
    def __init__(self, path: Path) -> None:
        self.lines = path.read_text(encoding="utf-8").replace("\u2212", "-").replace("\u2013", "-").split("\n")
        # behind the list of tables
        self.body = self.find("8.5.6 ", 9000)

    def find(self, wanted: str, start: int) -> int:
        found = next((i for i, line in enumerate(self.lines) if i >= start and wanted in line), None)
        if found is None:
            sys.exit(f"cannot find {wanted}")
        return found

    def between(self, first: str, last: str) -> list[str]:
        start = self.find(first, self.body)
        return self.lines[start : self.find(last, start + 1)]


class Contexts:
    """The pairs of m and n by the kind of slice (I, then cabac_init_idc) and by ctxIdx."""

    def __init__(self, text: Text) -> None:
        self.text = text
        self.start: list[list[tuple[int, int] | None]] = [[None] * CONTEXTS for _ in range(SLICE_KINDS)]
        for m, n in self.pairs("9-12", 11, 1):
            for kind in range(SLICE_KINDS):
                self.put(kind, range(11), m, n)
        for kind, (m, n) in enumerate(self.pairs("9-13", 13, 3), 1):
            self.put(kind, range(11, 24), m, n)
        rows = [row for row in self.rows("9-14", 16) if "-" not in "".join(row)]
        rows = [row for row in rows if row[0] != "24"]
        require(len(rows) == SLICE_KINDS - 1, "table 9-14")
        for kind, (m, n) in enumerate(zip(M_OF_TABLE_9_14, rows, strict=True), 1):
            self.put(kind, range(24, 40), map(str, m), n)
        for kind, (m, n) in enumerate(self.pairs("9-15", 14, 3), 1):
            self.put(kind, range(40, 54), m, n)
        for kind, (m, n) in enumerate(self.pairs("9-16", 9, SLICE_KINDS)):
            self.put(kind, [*range(54, 60), 399, 400, 401], m, n)
        for m, n in self.pairs("9-17", 10, 1):
            for kind in range(SLICE_KINDS):
                self.put(kind, range(60, 70), m, n)
        self.read_long_tables()
        gaps = [i for row in self.start[1:] for i in range(11, CONTEXTS) if row[i] is None and i != TERMINATE]
        require(not gaps, f"contexts {gaps[:5]}")

    def put(self, kind: int, indices: Iterable[int], m: Iterable[str], n: Iterable[str]) -> None:
        for index, first, second in zip(indices, m, n, strict=True):
            if first != "na":
                pair = (int(first), int(second))
                require(self.start[kind][index] in {None, pair}, f"context {index}, which comes twice")
                self.start[kind][index] = pair

    def rows(self, table: str, width: int) -> list[list[str]]:
        start = next(
            i
            for i, line in enumerate(self.text.lines)
            if i > self.text.body and f"Table {table} " in line and "Values" in line
        )
        rows = []
        for line in self.text.lines[start : start + 60]:
            if "Table 9" in line and table not in line:
                break
            row = line.split()[-width:]
            if len(row) == width and all(re.fullmatch(r"-?\d+|na", cell) for cell in row):
                rows.append(row)
        return rows

    def pairs(self, table: str, width: int, count: int) -> list[tuple[list[str], list[str]]]:
        rows = self.rows(table, width)
        # the first row may be that of the indices
        rows = rows[len(rows) - 2 * count :]
        require(len(rows) == 2 * count, f"table {table}")
        return list(zip(rows[::2], rows[1::2], strict=True))

    def read_long_tables(self) -> None:
        """Tables 9-18 to 9-33: the index and four pairs, once or twice in a line."""
        width = 1 + 2 * SLICE_KINDS
        for line in self.text.between("Table 9-18 - Values", "9.3.1.2"):
            words = line.split()
            if not words or not all(re.fullmatch(r"-?\d+", word) for word in words) or len(words) % width:
                continue
            row = numbers(line)
            misprinted, meant = 641, 541
            if row[0] == meant - 44 and row[width] == misprinted:
                row[width] = meant
            for at in range(0, len(row), width):
                for kind in range(SLICE_KINDS):
                    pair = row[at + 1 + 2 * kind : at + 3 + 2 * kind]
                    self.put(kind, [row[at]], [str(pair[0])], [str(pair[1])])

    def rust(self, count: int) -> str:
        text = "//! Start of the contexts of CABAC, tables 9-12 to 9-33 of ITU-T H.264: `m` and `n` by `ctxIdx`, for I slices and for the "
        text += f"three values of `cabac_init_idc`. {GENERATED}\n\npub(crate) const CONTEXTS: usize = {count};\n\n"
        text += "/// Contexts that a kind of slice does not use are zero.\n#[rustfmt::skip]\n"
        text += f"pub(crate) static CONTEXT_STARTS: [[(i8, i8); CONTEXTS]; {SLICE_KINDS}] = [\n"
        for row in self.start:
            pairs = [f"({m}, {n})," for m, n in ((pair or (0, 0)) for pair in row[:count])]
            text += "    [\n"
            for at in range(0, count, CONTEXT_COLUMNS):
                text += f"        {' '.join(pairs[at : at + CONTEXT_COLUMNS])}\n"
            text += "    ],\n"
        return text + "];\n"


def check_codes(codes: Codes, name: str) -> None:
    clash = any(a != b and b.startswith(a) for a in codes for b in codes)
    require(len(set(codes)) == len(codes) and not clash, f"the codes of {name}")


def columns(lines: Sequence[str], count: int, name: str) -> list[Codes]:
    table: list[Codes] = [[] for _ in range(count)]
    for line in lines:
        value, *codes = cells(line)
        if value.isdigit() and len(codes) == count and all(re.fullmatch(r"[01]+|-", code) for code in codes):
            for column, code in zip(table, codes, strict=True):
                if code != "-":
                    require(len(column) == int(value), name)
                    column.append(code)
    for column in table:
        check_codes(column, name)
    return table


def tokens(text: Text) -> list[dict[tuple[int, int], str]]:
    """Table 9-5 by the count of coefficients and the ones among the last of them."""
    kinds = 6
    table: list[dict[tuple[int, int], str]] = [{} for _ in range(kinds)]
    for line in text.between("Table 9-5 - ", "9.2.2  "):
        parts = re.match(r"^\s*([0-3])\s+(\d+)\s{2,}(.*)$", line)
        codes = cells(parts[3]) if parts else []
        if parts and len(codes) == kinds:
            for column, code in zip(table, codes, strict=True):
                if code != "-":
                    column[int(parts[2]), int(parts[1])] = code
    for column in table:
        check_codes(list(column.values()), "coeff_token")
    require([len(column) for column in table] == [62, 62, 62, 62, 14, 30], "table 9-5")
    return table


def runs(text: Text) -> list[Codes]:
    kinds = 7
    table: list[Codes] = [[] for _ in range(kinds)]
    for line in text.between("Table 9-10 - ", "9.2.4  "):
        words = line.split()
        if len(words) == kinds + 1 and words[0].isdigit() and all(re.fullmatch(r"[01]+|-", word) for word in words[1:]):
            for column, code in zip(table, words[1:], strict=True):
                if code != "-":
                    column.append(code)
        elif words and words[0] == str(kinds + 1) and len(words) == kinds:
            # the first column is empty here
            table[-1].append(words[-1])
    for column in table:
        check_codes(column, "run_before")
    require([len(column) for column in table] == [2, 3, 4, 5, 6, 7, 15], "table 9-10")
    return table


def code_tables(text: Text, *, only_420: bool) -> str:
    def literal(code: str) -> str:
        return f"({len(code)}, 0b{code})"

    def lists(name: str, doc: str, table: list[Codes]) -> str:
        rows = "".join(f"    &[{', '.join(map(literal, row))}],\n" for row in table)
        return f"\n/// {doc}\n#[rustfmt::skip]\npub(crate) static {name}: [&[Code]; {len(table)}] = [\n{rows}];\n"

    kinds = tokens(text)
    chroma = "for the DC of chroma in 4:2:0"
    if only_420:
        kinds = kinds[:5]
    else:
        chroma += " and 4:2:2"
    out = f"//! Codes of CAVLC, tables 9-5 and 9-7 to 9-10 of ITU-T H.264, as pairs of the length and the bits. {GENERATED}\n\n"
    out += "/// Length and bits.\npub(crate) type Code = (u8, u16);\n\n"
    out += "/// `coeff_token` by the count of coefficients and the ones among the last of them, for `nC` below 2, 4 and 8, from 8 "
    out += f"on, and {chroma}. Length 0 marks what does not occur.\n#[rustfmt::skip]\n"
    out += f"pub(crate) static COEFFICIENT_TOKENS: [[[Code; 4]; 17]; {len(kinds)}] = [\n"
    for kind in kinds:
        out += "    [\n"
        for count in range(17):
            row = [literal(kind[count, ones]) if (count, ones) in kind else "(0, 0)" for ones in range(4)]
            out += f"        [{', '.join(row)}],\n"
        out += "    ],\n"
    out += "];\n"
    zeros = columns(text.between("Table 9-7 - ", "Table 9-8 - "), 7, "total_zeros")
    zeros += columns(text.between("Table 9-8 - ", "Table 9-9 - "), 8, "total_zeros")
    require([len(column) for column in zeros] == list(range(16, 1, -1)), "tables 9-7 and 9-8")
    out += lists(
        "TOTAL_ZEROS",
        "`total_zeros` of blocks of 15 or 16 coefficients, by the count of coefficients from 1 on.",
        zeros,
    )
    of_chroma = columns(text.between("(a) Chroma DC 2x2", "(b) Chroma DC 2x4"), 3, "total_zeros")
    out += lists("TOTAL_ZEROS_DC_420", "`total_zeros` of the four DC coefficients of chroma in 4:2:0.", of_chroma)
    if not only_420:
        of_chroma = columns(text.between("(b) Chroma DC 2x4", "Table 9-10 - "), 7, "total_zeros")
        out += lists("TOTAL_ZEROS_DC_422", "`total_zeros` of the eight DC coefficients of chroma in 4:2:2.", of_chroma)
    return out + lists("RUNS_BEFORE", "`run_before` by the zeros left, from 1 to 6 and more.", runs(text))


def static(name: str, doc: str, kind: str, values: Sequence[object], columns: int = SMALL_COLUMNS) -> str:
    rows = [" ".join(f"{value}," for value in values[at : at + columns]) for at in range(0, len(values), columns)]
    body = "".join(f"    {row}\n" for row in rows)
    return f"\n/// {doc}\n#[rustfmt::skip]\npub(crate) static {name}: {kind} = [\n{body}];\n"


def scan(text: Text, table: str, end: str, order: str, side: int) -> list[int]:
    pairs = []
    for line in text.between(table, end):
        words = line.split()
        if words and words[0] == order:
            # cij with one digit for the row and one for the column
            pairs += [int(word[1]) * side + int(word[2]) for word in words[1:]]
    require(sorted(pairs) == list(range(side * side)), f"the {order} scan")
    return pairs


def named_rows(lines: Iterable[str], name: str) -> list[int]:
    return [value for line in lines if line.strip().startswith(name) for value in numbers(line.replace(name, ""))]


def least_ranges(text: Text) -> list[list[int]]:
    table: dict[int, list[int]] = {}
    for line in text.between("Table 9-44 - ", "Table 9-45 - "):
        row = numbers(line)
        if len(row) == 10 and re.fullmatch(r"[\d\s]+", line):
            table[row[0]], table[row[5]] = row[1:5], row[6:]
    require(sorted(table) == list(range(64)), "table 9-44")
    return [table[state] for state in range(64)]


def patterns(text: Text) -> list[list[list[int]]]:
    tables: list[list[list[int]]] = [[], []]
    part = 0
    for line in text.between("Table 9-4 - Assignment", "9.2 "):
        if "(b) ChromaArrayType" in line:
            part = 1
        row = numbers(line)
        if len(row) == 3 and re.fullmatch(r"[\d\s]+", line) and row[0] == len(tables[part]):
            tables[part].append(row[1:])
    require([len(table) for table in tables] == [48, 16], "table 9-4")
    return tables


def positions_of_large(text: Text) -> list[list[int]]:
    width = 4
    table: dict[int, list[int]] = {}
    # on two pages
    start = text.find("Table 9-43 - Mapping", text.body)
    for line in text.lines[start : start + 110]:
        row = numbers(line)
        if len(row) in {width, 2 * width} and re.fullmatch(r"[\d\s]+", line):
            for at in range(0, len(row), width):
                table[row[at]] = row[at + 1 : at + width]
    require(sorted(table) == list(range(63)), "table 9-43")
    return [table[position] for position in range(63)]


def small_tables(text: Text, *, for_decoder: bool) -> str:
    scans = [
        ("ZIGZAG_4X4", "Table 8-13: place (row by row) of each coefficient in frame macroblocks.", "zig-zag", 4),
        ("FIELD_4X4", "The same in field macroblocks.", "field", 4),
        ("ZIGZAG_8X8", "Table 8-14: place of each coefficient of an 8x8 block in frame macroblocks.", "zig-zag", 8),
        ("FIELD_8X8", "The same in field macroblocks.", "field", 8),
    ]
    out = f"//! Orders of coefficients, the states of the arithmetic coder and other small tables of ITU-T H.264. {GENERATED}\n"
    for name, doc, order, side in scans:
        table, end = ("Table 8-13 - ", "Table 8-14 - ") if side == 4 else ("Table 8-14 - ", "8.5.8 ")
        if for_decoder or order == "zig-zag":
            out += static(name, doc, f"[u8; {side * side}]", scan(text, table, end, order, side))
    if for_decoder:
        for side, number in ((4, 3), (8, 4)):
            lists = [
                named_rows(text.lines[: text.body], f"Default_{side}x{side}_{kind}[ idx ]")
                for kind in ("Intra", "Inter")
            ]
            require([len(row) for row in lists] == [side * side] * 2, f"table 7-{number}")
            name = f"DEFAULT_{side}X{side}"
            out += static(name, f"Table 7-{number}, intra and inter.", f"[[u8; {side * side}]; 2]", lists, 1)
    transitions = text.between("Table 9-45 - ", "9.3.3.2.2 ")
    for name, element in (("NEXT_STATE_LEAST", "transIdxLPS"), ("NEXT_STATE_MOST", "transIdxMPS")):
        states = named_rows(transitions, element)
        require(len(states) == 64, "table 9-45")
        out += static(name, f"Table 9-45: `{element}`.", "[u8; 64]", states)
    out += static("LEAST_RANGES", "Table 9-44: `rangeTabLPS`.", "[[u8; 4]; 64]", least_ranges(text), 8)
    with_chroma, without = patterns(text)
    doc = "Table 9-4 (a): `coded_block_pattern` of intra and of inter macroblocks by `codeNum`, in 4:2:0 and 4:2:2."
    out += static("CODED_PATTERNS_WITH_CHROMA", doc, "[[u8; 2]; 48]", with_chroma, 8)
    if for_decoder:
        out += static(
            "CODED_PATTERNS", "Table 9-4 (b): the same without chroma or in 4:4:4.", "[[u8; 2]; 16]", without, 8
        )
    frame, field, last = zip(*positions_of_large(text), strict=True)
    element = "Table 9-43: context of `significant_coeff_flag` in 8x8 blocks of frame"
    if for_decoder:
        table = [list(frame), list(field)]
        out += static("SIGNIFICANT_8X8", f"{element} and of field macroblocks.", "[[u8; 63]; 2]", table, 1)
    else:
        out += static("SIGNIFICANT_8X8", f"{element} macroblocks.", "[u8; 63]", frame)
    return out + static("LAST_8X8", "Table 9-43: context of `last_significant_coeff_flag`.", "[u8; 63]", last)


def filter_tables(text: Text) -> str:
    half = 26
    rows = []
    for line in text.between("Table 8-16 - Derivation", "8.7.2.4 "):
        plain = re.sub(r"bS = \d", "", line)
        row = re.findall(r"(?<![\d-])\d+(?![\d-])", plain)
        letters = re.sub(r"[\d\s]", "", plain)
        if len(row) == half and len(letters) < 6:
            rows.append([int(value) for value in row])
    rows = [row for row in rows if row not in (list(range(half)), list(range(half, 2 * half)))]
    require(len(rows) == 10, "tables 8-16 and 8-17")
    alpha, beta = rows[0] + rows[2], rows[1] + rows[3]
    clips = [rows[4 + strength] + rows[7 + strength] for strength in range(3)]
    require(all(row == sorted(row) for row in (alpha, beta, *clips)), "tables 8-16 and 8-17")
    out = f"//! Thresholds of the deblocking filter, tables 8-16 and 8-17 of ITU-T H.264. {GENERATED}\n"
    out += static("ALPHA", "Table 8-16.", "[u8; 52]", alpha)
    out += static("BETA", "Table 8-16.", "[u8; 52]", beta)
    return out + static("CLIPS", "Table 8-17 by strength, without the strength zero.", "[[u8; 52]; 3]", clips, 1)


def main() -> None:
    text = Text(Path(sys.argv[1]))
    contexts = Contexts(text)
    for folder, for_decoder in (("src/decoders", True), ("src/encoders", False)):
        target = ROOT / folder / "h264" / "tables"
        target.mkdir(exist_ok=True)
        files = {
            "contexts.rs": contexts.rust(CONTEXTS if for_decoder else ENCODER_CONTEXTS),
            "codes.rs": code_tables(text, only_420=not for_decoder),
            "small.rs": small_tables(text, for_decoder=for_decoder),
            "filter.rs": filter_tables(text),
        }
        for name, content in files.items():
            (target / name).write_text(content, encoding="utf-8")


if __name__ == "__main__":
    main()
