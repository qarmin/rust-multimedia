"""Prints `src/codecs/musepack/tables.rs` from `libmpcdec/huffman.c` of the decoder of Musepack (BSD-3-Clause): every list of codes in the form that `Codebook::new` takes.

Usage: uv run scripts/musepack_tables.py <path of huffman.c> > src/codecs/musepack/tables.rs
"""

import re
import sys
from pathlib import Path

LONGEST = 16
type Rows = list[tuple[int, int, int]]
"""Lowest code of 16 bits, length and value, from the highest code down."""

OLD = {
    "HuffHdr": ("OLD_QUANTIZERS", "Change of the quantizer from the band below, 4 for one that is written out."),
    "HuffSCFI": ("OLD_SHARING", "Which parts of a frame share a level."),
    "HuffDSCF": ("OLD_LEVELS", "Change of a level, 8 for one that is written out."),
}
NEW = {
    "SCFI_1": ("SHARING", "Which parts of a frame share a level, for one channel."),
    "SCFI_2": ("SHARING_OF_BOTH", "The same for both channels, the first one in the upper two bits."),
    "DSCF_1": (
        "LEVELS_INSIDE",
        "Change of a level inside of a frame, 31 more than it is; 31 itself stands for a large one.",
    ),
    "DSCF_2": (
        "LEVELS_BETWEEN",
        "Change of a level since the last frame, 31 more than it is; 64 stands for a large one.",
    ),
    "Bands": ("BANDS", "Change of the number of bands, modulo 33."),
    "Res_1": ("QUANTIZERS_LOW", "Change of the quantizer from the band above, modulo 17, when that one is at most 2."),
    "Res_2": ("QUANTIZERS_HIGH", "The same for higher ones."),
    "Q1": ("COUNTS", "How many of 18 samples are not zero."),
    "Q2_1": ("TRIPLES_QUIET", "Three samples of 5 steps."),
    "Q2_2": ("TRIPLES_LOUD", "Three samples of 5 steps behind louder ones."),
    "Q3": ("PAIRS_7", "Two samples of 7 steps, the first one in the lower four bits."),
    "Q4": ("PAIRS_9", "Two samples of 9 steps, the first one in the lower four bits."),
}


def lists(text: str) -> dict[str, list[list[int]]]:
    """The numbers of every table by its name, for those with two versions one after the other."""
    found = {}
    for name, body in re.findall(r"mpc_(?:table|huff|sym)_(\w+)\s*(?:\[[\d ]*\]\s*)+=\s*\{(.*?)\};", text, re.DOTALL):
        parts = re.split(r"\}\s*,\s*\{\s*\{", body) if body.count("{") > body.count("{0x") else [body]
        numbers = [[int(value, 0) for value in re.findall(r"-?(?:0x[0-9a-f]+|\d+)", part)] for part in parts]
        kind = "sym_" if f"mpc_sym_{name} " in text and "{" not in body else ""
        found[kind + name] = numbers
    return found


def rows(numbers: list[int]) -> Rows:
    return [(numbers[at], numbers[at + 1], numbers[at + 2]) for at in range(0, len(numbers), 3)]


def with_symbols(table: Rows, symbols: list[int]) -> Rows:
    """Rows of these tables stand for all codes of one length."""
    codes = []
    end = 1 << LONGEST
    for lowest, length, last in table:
        if length:
            step = 1 << (LONGEST - length)
            codes += [
                (code, length, symbols[(last - code // step) % 256]) for code in range(end - step, lowest - 1, -step)
            ]
        end = lowest
    return codes


def show(name: str, text: str, codes: Rows) -> None:
    if sum(1 << (LONGEST - length) for _, length, _ in codes) != 1 << LONGEST:
        sys.exit(f"{name}: codes are missing")
    values = ", ".join(f"0x{length << 8 | value & 0xFF:04x}" for _, length, value in reversed(codes))
    print(f"\n/// {text}\npub(super) const {name}: [u16; {len(codes)}] = [{values}];")


def main() -> None:
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    found = lists(Path(sys.argv[1]).read_text(encoding="latin-1"))
    print(
        "//! Codes of Musepack, values of libmpcdec (BSD-3-Clause, see `LICENSE_THIRD_PARTY`), written by `scripts/musepack_tables.py`: from the lowest code up its length and, in the lower 8 bits, its value."
    )
    print("\n// Version 7.")
    for source, (name, text) in OLD.items():
        show(name, text, rows(found[source][0]))
    for quantizer in range(1, 8):
        for variant, numbers in enumerate(found[f"HuffQ{quantizer}"]):
            show(f"OLD_SAMPLES_{quantizer}_{variant}", f"Samples of quantizer {quantizer}.", rows(numbers))
    print("\n// Version 8.")
    for source, (name, text) in NEW.items():
        show(name, text, with_symbols(rows(found[source][0]), found[f"sym_{source}"][0]))
    for quantizer in range(5, 9):
        for variant, kind in enumerate(("quiet", "loud"), 1):
            source = f"Q{quantizer}_{variant}"
            codes = with_symbols(rows(found[source][0]), found[f"sym_{source}"][0])
            show(f"SAMPLES_{quantizer}_{kind.upper()}", f"Samples of quantizer {quantizer} behind {kind} ones.", codes)
    codes = with_symbols(rows(found["Q9up"][0]), found["sym_Q9up"][0])
    show("SAMPLES_HIGH", "The upper 8 bits of samples of quantizer 9 and higher ones.", codes)


if __name__ == "__main__":
    main()
