"""Compares the tables of codes in our Rust sources with those that were found, or writes them."""

import re
import sys
from pathlib import Path

WRITE = "--write"
TABLE = re.compile(r"(const (\w+): \[Code<[^=]*= \[\n)(.*?)(\];)", re.DOTALL)
ENTRY = re.compile(r"\(0x([0-9a-f]+), (\d+), (\([^)]*\)|[^()]*?)\)")
FEWEST_IN_LINE = 90
Meaning = tuple[int, ...] | int
Codes = dict[str, Meaning]


def _meaning(text: str, names: dict[str, int]) -> Meaning:
    values = [sum(names.get(part) or int(part) for part in item.split(" | ")) for item in text.strip("()").split(", ")]
    return tuple(values) if text.startswith("(") else values[0]


def _written(meaning: Meaning, names: dict[str, int]) -> str:
    if isinstance(meaning, tuple):
        return f"({', '.join(map(str, meaning))})"
    if any(value == meaning for name, value in names.items() if name.endswith("INCREMENT")):
        return next(name for name, value in names.items() if value == meaning)
    flags = {name: value for name, value in names.items() if not name.endswith("INCREMENT")}
    if flags:
        return " | ".join(name for name, value in flags.items() if meaning & value)
    return str(meaning)


def _body(codes: Codes, names: dict[str, int]) -> str:
    """Numbers in their order, everything else in that of the codes."""
    by_meaning = all(isinstance(meaning, int) for meaning in codes.values()) and not names
    in_order = sorted(codes.items(), key=lambda item: item[1] if by_meaning else (len(item[0]), item[0]))
    lines = [""]
    for code, meaning in in_order:
        if len(lines[-1]) > FEWEST_IN_LINE:
            lines.append("")
        lines[-1] += f" (0x{int(code, 2):x}, {len(code)}, {_written(meaning, names)}),"
    return "".join(f"   {line}\n" for line in lines)


def handle(found: dict[str, Codes], arguments: list[str], names: dict[str, dict[str, int]] | None = None) -> int:
    """Compares the tables of the files, or writes them if the first argument tells so. `names` are constants by table."""
    names = names or {}
    is_same = True
    for path in map(Path, arguments):
        if str(path) == WRITE:
            continue
        text = path.read_text(encoding="utf-8")

        def written(table: re.Match[str]) -> str:
            head, name, _, end = table.groups()
            return head + _body(found[name], names.get(name, {})) + end if name in found else table[0]

        if arguments[0] == WRITE:
            path.write_text(TABLE.sub(written, text), encoding="utf-8")
            continue
        for _, name, body, _ in TABLE.findall(text):
            if name in found:
                entries = ENTRY.findall(body)
                ours = {
                    format(int(bits, 16), f"0{size}b"): _meaning(about, names.get(name, {}))
                    for bits, size, about in entries
                }
                differences = ours.items() ^ found[name].items()
                is_same &= not differences
                print(f"{path} {name}: {len(ours)} codes, {differences or 'as they should be'}", file=sys.stderr)
    return int(not is_same)
