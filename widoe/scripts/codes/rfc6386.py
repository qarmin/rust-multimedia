#!/usr/bin/env python3
"""Takes the tables of VP8 out of the text of RFC 6386 and compares those in our sources with them.

`rfc6386.py RFC6386.TXT [FILE.rs ...]` tells for each constant of the files whether its numbers are those of the RFC, or
prints the numbers of all tables if there are no files.
"""

import re
import sys
from pathlib import Path

# our names, and how the definition of the table begins
TABLES = {
    "KEYFRAME_YMODE_PROBS": "const Prob kf_ymode_prob [num_ymodes - 1] =",
    "KEYFRAME_UV_MODE_PROBS": "const Prob kf_uv_mode_prob [num_uv_modes - 1] =",
    "KEYFRAME_BPRED_MODE_PROBS": "static const unsigned char kf_b_mode_probs[10][10][9] =",
    "COEFF_UPDATE_PROBS": "const Prob coeff_update_probs [4] [8] [3] [num_dct_tokens-1] =",
    "COEFF_PROBS": "const Prob default_coeff_probs [4] [8] [3] [num_dct_tokens - 1] =",
    "COEFF_BANDS": "const int coeff_bands [16] =",
    "DC_QUANT": "static const int dc_qlookup[QINDEX_RANGE] =",
    "AC_QUANT": "static const int ac_qlookup[QINDEX_RANGE] =",
    "BPRED_MODE_PROBS": "const Prob bmode_prob [num_intra_bmodes - 1] =",
    "MODE_CONTEXTS": "const int vp8_mode_contexts[6][4] =",
    "SPLIT_PROBS": "const Prob mvpartition_probs [mvnum_partition - 1] =",
    "SUB_VECTOR_PROBS": "const Prob sub_mv_ref_prob [5][num_sub_mv_ref - 1] =",
    "DEFAULT_VECTOR_PROBS": "const MV_CONTEXT default_mv_context[2] =",
    "VECTOR_UPDATE_PROBS": "const MV_CONTEXT vp8_mv_update_probs[2] =",
    "SIX_TAP": "const int filters [8] [6] =",
}
PAGE = re.compile(r"^(Bankoski, et al\..*|RFC 6386 .*)$", re.MULTILINE)
COMMENT = re.compile(r"/\*.*?\*/|//[^\n]*", re.DOTALL)
END = re.compile(r";|---- End code block")
NUMBER = re.compile(r"-?\b\d+\b")


def numbers(text: str) -> list[int]:
    return [int(number) for number in NUMBER.findall(text)]


def of_specification(text: str) -> dict[str, list[int]]:
    text = COMMENT.sub("", PAGE.sub("", text))
    tables = {}
    for name, definition in TABLES.items():
        start = text.index(definition) + len(definition)
        # one table has no semicolon
        end = END.search(text, start)
        tables[name] = numbers(text[start : end.start() if end else None])
    return tables


def of_source(text: str) -> dict[str, list[int]]:
    """Constants of a Rust file."""
    items = re.findall(r"const (\w+): [^=]*=\s+(.*?);\n", text, re.DOTALL)
    return {name: numbers(COMMENT.sub("", value)) for name, value in items}


def main() -> int:
    tables = of_specification(Path(sys.argv[1]).read_text(encoding="utf-8"))
    if len(sys.argv) == 2:
        for name, values in tables.items():
            print(name, values)
    different = 0
    for path in sys.argv[2:]:
        for name, values in of_source(Path(path).read_text(encoding="utf-8")).items():
            if name in tables:
                is_same = tables[name] == values
                different += not is_same
                print(f"{path} {name}: {len(values)} numbers {'as in' if is_same else 'DIFFERENT FROM'} the RFC")
    return min(different, 1)


if __name__ == "__main__":
    sys.exit(main())
