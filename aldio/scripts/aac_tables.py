"""Prints the code lists of `src/codecs/aac/huffman.rs` from `src/tables/huffman_data.rs` of the crate ruaac (MIT).

A code becomes one number: its length above 10 bits of the value, in the order of the codes. `--sbr` prints `src/codecs/aac/sbr/tables.rs` from `src/tables/sbr_data.rs`, with 7 bits of the value.
"""

import re
import sys
from collections.abc import Callable
from pathlib import Path

VALUE_BITS = 10
SBR_VALUE_BITS = 7
FULL_BITS = 24
CODES_IN_LINE = 14
# places of a quad count each value from 0 to 2, those of a pair each value from 0 to one less than the number here
PAIR_VALUES = {5: 9, 6: 9, 7: 8, 8: 8, 9: 13, 10: 13, 11: 17}


def quad(place: int) -> int:
    return sum((place // 3**digit % 3) << 2 * digit for digit in range(4))


def pair(values: int) -> Callable[[int], int]:
    return lambda place: place // values << 5 | place % values


def codes(source: str, name: str, value: Callable[[int], int], value_bits: int = VALUE_BITS) -> list[int]:
    found = re.search(rf"\b{name}: \[\(u32, u8\); (\d+)\] = \[(.*?)\n\];", source, re.DOTALL)
    if found is None:
        sys.exit(f"no table {name}")
    entries = [(int(code), int(length)) for code, length in re.findall(r"\((\d+), (\d+)\)", found[2])]
    if len(entries) != int(found[1]):
        sys.exit(f"{name}: {len(entries)} codes")
    in_order = sorted(
        (code << FULL_BITS - length, length, value(place)) for place, (code, length) in enumerate(entries)
    )
    expected = 0
    for code, length, _ in in_order:
        if code != expected:
            sys.exit(f"{name}: a code is missing")
        expected += 1 << FULL_BITS - length
    if expected != 1 << FULL_BITS:
        sys.exit(f"{name}: codes are missing at the end")
    return [length << value_bits | what for _, length, what in in_order]


def print_rows(head: str, values: list[str], in_line: int) -> None:
    print(f"{head} = [")
    for start in range(0, len(values), in_line):
        print("    " + " ".join(f"{value}," for value in values[start : start + in_line]))
    print("];\n")


def numbers(source: str, name: str) -> list[str]:
    found = re.search(rf"\b{name}: \[f32; \d+\] = \[(.*?)\n\];", source, re.DOTALL)
    if found is None:
        sys.exit(f"no table {name}")
    return re.findall(r"-?[\d.]+(?:e-?\d+)?", found[1])


def print_sbr(source: str) -> None:
    print(
        "//! Codes and signals of band replication and parametric stereo, printed by `scripts/aac_tables.py --sbr`.\n"
    )
    for name in re.findall(r"const (\w+): \[\(u32, u8\)", source):
        values = codes(source, name, lambda place: place, SBR_VALUE_BITS)
        print_rows(
            f"pub(super) const {name}: [u16; {len(values)}]", [f"0x{code:04x}" for code in values], CODES_IN_LINE
        )
    window = numbers(source, "QMF_WINDOW")
    size = len(window)
    half = size // 2
    if any(abs(float(window[place])) != abs(float(window[size - place])) for place in range(1, half)):
        sys.exit("the window is not symmetrical")
    print(
        "/// First half of the window of the filter banks and its middle; the other half mirrors it, see `qmf::window`."
    )
    print_rows(f"pub(super) static WINDOW: [f32; {half + 1}]", window[: half + 1], 8)
    noise = [
        f"[{re_part}, {im_part}]"
        for re_part, im_part in zip(numbers(source, "NOISE_RE"), numbers(source, "NOISE_IM"), strict=True)
    ]
    print("/// Noise for the high bands, real and imaginary parts.")
    print_rows(f"pub(super) static NOISE: [[f32; 2]; {len(noise)}]", noise, 4)


def main() -> None:
    source = Path(sys.argv[-1]).read_text(encoding="utf-8")
    if "--sbr" in sys.argv:
        print_sbr(source)
        return
    tables = {}
    for number in range(1, 12):
        if number in PAIR_VALUES:
            tables[f"PAIRS_{number}"] = codes(source, f"SPECTRAL_{number}", pair(PAIR_VALUES[number]))
        else:
            tables[f"QUADS_{number}"] = codes(source, f"SPECTRAL_{number}", quad)
    tables["SCALE"] = codes(source, "SCALEFACTOR", lambda place: place)
    for name, values in tables.items():
        print(f"const {name}: [u16; {len(values)}] = [")
        for start in range(0, len(values), CODES_IN_LINE):
            print("    " + " ".join(f"0x{code:04x}," for code in values[start : start + CODES_IN_LINE]))
        print("];\n")


if __name__ == "__main__":
    main()
