#!/usr/bin/env python3
"""Takes the codes that MPEG-4 part 2 shares with H.263 from the text of ITU-T Rec. H.263 (01/2005), which is free.

`h263.py H263.TXT [--write] FILE.rs ...` compares the constants of the files with them, or writes these, where the text comes from `pdftotext -layout`. Tables 7, 8, 12, 14 and 16 of H.263 are
B-6, B-7, B-8, B-12 and B-17 of ISO/IEC 14496-2; table I.2 is only in H.263. That one has no macroblocks with four vectors and a quantizer, and its
longest code of a vector has a counterpart for the other sign.
"""

import re
import sys
from itertools import pairwise
from pathlib import Path

import rust_tables
from rust_tables import Codes

STUFFING = "Stuffing"
NOT_IN_MPEG4 = 5
OUR_STUFFING = (5, 0)
WORD = r"((?:[01]+ )*[01]+)"
# the counterpart of the longest code of a vector
POSITIVE_END = "0000000000100"


def table(text: str, number: str) -> list[str]:
    """Lines of a table, which may go on under the same title on the next page."""
    lines, is_inside = [], False
    for line in text.splitlines():
        title = re.match(r"\s*Table (\S+)/H\.263 ", line)
        if title:
            is_inside = title[1] == number
        elif re.match(r"\d+\.\d", line):
            is_inside = False
        elif is_inside:
            lines.append(line.replace("\u2013", "-").strip())
    return lines


def macroblocks(lines: list[str]) -> Codes:
    codes: Codes = {}
    for line in lines:
        if row := re.fullmatch(rf"\d+\s+(\d|{STUFFING})\s+([01]{{2}}|-)\s+(\d+)\s+{WORD}", line):
            kind, chroma, length, code = row.groups()
            meaning = OUR_STUFFING if kind == STUFFING else (int(kind), int(chroma, 2))
            if kind == STUFFING or int(kind) != NOT_IN_MPEG4:
                codes[checked(code, length)] = meaning
    return codes


def luma_patterns(lines: list[str]) -> Codes:
    codes: Codes = {}
    for line, below in pairwise(lines):
        if row := re.fullmatch(rf"\d+\s+([01]{{2}})\s+[01]{{2}}\s+(\d+)\s+{WORD}", line):
            lower = re.fullmatch(r"([01]{2})\s+[01]{2}", below)
            if lower:
                codes[checked(row[3], row[2])] = int(row[1] + lower[1], 2)
    return codes


def vectors(lines: list[str]) -> dict[str, int]:
    codes: dict[str, int] = {}
    for line in lines:
        if row := re.fullmatch(rf"\d+\s+(-?[\d.]+)(?:\s+-?[\d.]+)?\s+(\d+)\s+{WORD}", line):
            codes[checked(row[3], row[2])] = round(2 * float(row[1]))
    return codes


def coefficients(lines: list[str]) -> Codes:
    codes: Codes = {}
    for line in lines:
        if row := re.fullmatch(rf"\d+\s+([01])\s+(\d+)\s+(\d+)\s+(\d+)\s+{WORD}s", line):
            codes[checked(row[5], str(int(row[4]) - 1))] = (int(row[1]), int(row[2]), int(row[3]))
    return codes


def checked(code: str, length: str) -> str:
    code = code.replace(" ", "")
    if len(code) != int(length):
        message = f"{code} should have {length} bits"
        raise ValueError(message)
    return code


def main() -> int:
    text = Path(sys.argv[1]).read_text(encoding="utf-8")
    differences = vectors(table(text, "14"))
    found: dict[str, Codes] = {
        "INTRA_MACROBLOCKS": macroblocks(table(text, "7")),
        "INTER_MACROBLOCKS": macroblocks(table(text, "8")),
        "LUMA_PATTERNS": luma_patterns(table(text, "12")),
        "VECTOR_DIFFERENCES": {**differences, POSITIVE_END: -min(differences.values())},
        "INTER_COEFFICIENTS": coefficients(table(text, "16")),
        "ALTERNATIVE_COEFFICIENTS": coefficients(table(text, "I.2")),
    }
    return rust_tables.handle(found, sys.argv[2:])


if __name__ == "__main__":
    sys.exit(main())
