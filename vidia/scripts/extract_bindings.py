#!/usr/bin/env python3
"""Takes the few structures and constants that `src/hw/` needs out of the bindings that bindgen makes of the headers of a driver interface.

The input is the output of bindgen (0.72 or newer, without layout tests, merged extern blocks or functions) for a header that includes those of libva or of NVIDIA; it is tens of thousands of lines long because of the accessors of bit fields. This script keeps the structures named in a list with everything they are made of, turns bit fields and unions of them with a number into numbers, writes the places of the fields as constants next to it, and adds the size of every structure, computed by the rules of C, as an assertion for the compiler.

Usage: extract_bindings.py BINDINGS LIST > OUTPUT

A line of LIST is `struct NAME`, `const NAME`, `union NAME FIELD...`, `name OLD NEW` or `# comment`. Unions that are not listed, and all other fields of one that is, become numbers without a meaning; pointers to functions become pointers. Constants of an enum are named as in the header, without the prefix that bindgen adds. The first lines of comment that begin with `#!` go into the output.
"""

from __future__ import annotations

import re
import sys
from dataclasses import dataclass, field
from pathlib import Path

PRIMITIVES = {
    "u8": (1, "u8"),
    "i8": (1, "i8"),
    "u16": (2, "u16"),
    "i16": (2, "i16"),
    "u32": (4, "u32"),
    "i32": (4, "i32"),
    "u64": (8, "u64"),
    "i64": (8, "i64"),
    "f32": (4, "f32"),
    "f64": (8, "f64"),
    "usize": (8, "usize"),
    "::std::os::raw::c_char": (1, "i8"),
    "::std::os::raw::c_schar": (1, "i8"),
    "::std::os::raw::c_uchar": (1, "u8"),
    "::std::os::raw::c_short": (2, "i16"),
    "::std::os::raw::c_ushort": (2, "u16"),
    "::std::os::raw::c_int": (4, "i32"),
    "::std::os::raw::c_uint": (4, "u32"),
    "::std::os::raw::c_ulong": (8, "c_ulong"),
    "::std::os::raw::c_longlong": (8, "i64"),
    "::std::os::raw::c_ulonglong": (8, "u64"),
}
POINTER_SIZE = 8
POINTERS = ("*mut ", "*const ", "::std::option::Option<")


@dataclass
class Record:
    kind: str
    fields: list[tuple[str, str]] = field(default_factory=list)


class Bindings:
    def __init__(self, text: str) -> None:
        self.aliases: dict[str, str] = dict(re.findall(r"^pub type (\w+) = ([^;]+);", text, re.MULTILINE))
        self.aliases |= {new: old for old, new in re.findall(r"^pub use self::(\w+) as (\w+);", text, re.MULTILINE)}
        self.constants: dict[str, tuple[str, str]] = {}
        for name, kind, value in re.findall(r"^pub const (\w+):\s+([^=]+) =\s*([^;]+);", text, re.MULTILINE):
            self.constants[name] = (kind.strip(), value.strip())
        self.records: dict[str, Record] = {}
        for kind, name, body in re.findall(r"^pub (struct|union) (\w+) \{\n(.*?)^\}", text, re.MULTILINE | re.DOTALL):
            without_docs = re.sub(r"^\s*#\[doc = \".*?\"\]\n", "", body, flags=re.MULTILINE)
            fields = re.findall(r"^\s*pub (\w+): (.*?),\n", without_docs, re.MULTILINE | re.DOTALL)
            self.records[name] = Record(kind, [(name, " ".join(type_.split())) for name, type_ in fields])
        self.bits: dict[str, list[tuple[str, int, int]]] = {}
        self.inline_bits: dict[tuple[str, str], list[tuple[str, int, int]]] = {}
        for name, body in re.findall(r"^impl (\w+) \{\n(.*?)^\}", text, re.MULTILINE | re.DOTALL):
            places = re.findall(
                r"pub fn set_(\w+)\(&mut self, val: [\w:]+\) \{.*?self\s*\.(_bitfield_\d+)\s*\.set_const::<(\d+)usize, (\d+)u8>",
                body,
                re.DOTALL,
            )
            for place, unit, start, width in places:
                found = (place, int(start), int(width))
                self.bits.setdefault(name, []).append(found)
                self.inline_bits.setdefault((name, unit), []).append(found)

    def resolve(self, name: str) -> str:
        while name in self.aliases:
            name = self.aliases[name]
        return name

    def number_of(self, name: str) -> str | None:
        """The primitive that stands for a union of bit fields and a number."""
        record = self.records.get(name)
        if record is None or record.kind != "union":
            return None
        numbers = [self.resolve(type_) for _, type_ in record.fields if self.resolve(type_) in PRIMITIVES]
        others = [type_ for _, type_ in record.fields if self.resolve(type_) not in PRIMITIVES]
        if len(numbers) == 1 and len(others) == 1 and others[0] in self.bits:
            return PRIMITIVES[numbers[0]][1]
        return None


class Writer:
    def __init__(self, bindings: Bindings, unions: dict[str, list[str]], names: dict[str, str]) -> None:
        self.bindings = bindings
        self.unions = unions
        self.names = names
        self.aliases: dict[str, str] = {}
        self.structs: dict[str, tuple[list[str], int]] = {}
        self.union_texts: list[str] = []
        self.places: list[str] = []
        self.layouts: dict[str, tuple[int, int]] = {}

    def public_name(self, name: str) -> str:
        return self.names.get(name, name.lstrip("_"))

    def type_of(self, type_: str) -> tuple[str, int, int]:
        """The text of a type with its size and alignment."""
        if array := re.fullmatch(r"\[(.*); (\d+)(?:usize)?\]", type_):
            text, size, alignment = self.type_of(array[1])
            count = int(array[2])
            return f"[{text}; {count}]", size * count, alignment
        if type_.startswith(POINTERS[:2]):
            return f"{type_.split(maxsplit=1)[0]} c_void", POINTER_SIZE, POINTER_SIZE
        resolved = self.bindings.resolve(type_)
        if resolved.startswith(POINTERS):
            return "*mut c_void", POINTER_SIZE, POINTER_SIZE
        if resolved in PRIMITIVES:
            size, text = PRIMITIVES[resolved]
            if type_ != resolved:
                self.aliases[type_] = text
                text = type_
            return text, size, size
        if number := self.bindings.number_of(resolved):
            size = next(size for size, text in PRIMITIVES.values() if text == number)
            return number, size, size
        if self.bindings.records.get(resolved, Record("struct")).kind == "union":
            return self.union_of(resolved)
        self.add_struct(resolved)
        size, alignment = self.layouts[resolved]
        return self.public_name(resolved), size, alignment

    def union_of(self, name: str) -> tuple[str, int, int]:
        aside = Writer(self.bindings, {}, {})
        layouts = [aside.type_of(type_)[1:] for _, type_ in self.bindings.records[name].fields]
        alignment = max(alignment for _, alignment in layouts)
        size = (max(size for size, _ in layouts) + alignment - 1) // alignment * alignment
        whole = f"[u{alignment * 8}; {size // alignment}]"
        if name not in self.unions:
            return whole, size, alignment
        public = self.public_name(name)
        if name not in self.layouts:
            self.layouts[name] = (size, alignment)
            types = dict(self.bindings.records[name].fields)
            lines = [f"    pub {place}: {self.type_of(types[place])[0]}," for place in self.unions[name]]
            lines.append(f"    pub whole: {whole},")
            self.union_texts.append(self.record_text("union", public, lines, size))
        return public, size, alignment

    def bits_of(self, struct: str, field_name: str, type_: str) -> tuple[str, int, int]:
        """The numbers that hold the bit fields that stand in the structure itself."""
        found = re.search(r"\[u8; (\d+)", type_)
        if found is None:
            sys.exit(f"{struct} has bit fields of the type {type_}")
        size = int(found[1])
        word = 4 if size % 4 == 0 else size
        if word not in (1, 2, 4):
            sys.exit(f"{struct} has bit fields of {size} bytes")
        for index in range(size // word):
            first = index * word * 8
            fields = [
                (place, start - first, width)
                for place, start, width in self.bindings.inline_bits.get((struct, f"_{field_name}"), [])
                if first <= start < first + word * 8
            ]
            if any(start + width > word * 8 for _, start, width in fields):
                sys.exit(f"{struct} has a bit field across two numbers")
            suffix = f"_{index}" if size > word else ""
            self.add_places(struct, f"{field_name}{suffix}", fields)
        text = f"u{word * 8}"
        return (f"[{text}; {size // word}]" if size > word else text), size, word

    def add_struct(self, name: str) -> None:
        name = self.bindings.resolve(name)
        if name in self.layouts:
            return
        record = self.bindings.records.get(name)
        if record is None or record.kind != "struct":
            sys.exit(f"{name} is no structure that this script understands")
        lines, end, largest = [], 0, 1
        for field_name, type_ in record.fields:
            if field_name.startswith("_bitfield_align"):
                continue
            field_name = field_name.replace("__bindgen_anon", "anonymous").removeprefix("_")
            if "__BindgenBitfieldUnit" in type_:
                text, size, alignment = self.bits_of(name, field_name, type_)
            else:
                text, size, alignment = self.type_of(type_)
            end = (end + alignment - 1) // alignment * alignment + size
            largest = max(largest, alignment)
            lines.append(f"    pub {field_name}: {text},")
            resolved = self.bindings.resolve(type_)
            if self.bindings.number_of(resolved):
                union = self.bindings.records[resolved]
                bits = next(type_ for _, type_ in union.fields if type_ in self.bindings.bits)
                self.add_places(name, field_name, self.bindings.bits[bits])
        size = (end + largest - 1) // largest * largest
        self.layouts[name] = (size, largest)
        self.structs[name] = (lines, size)

    def add_places(self, struct: str, field_name: str, places: list[tuple[str, int, int]]) -> None:
        words = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", re.sub(r"^_?(VA)?", "", struct))
        module = f"{words}_{field_name}".lower()
        lines = [f"/// Of `{field_name}` in [`{self.public_name(struct)}`](super::{self.public_name(struct)})."]
        lines.append(f"pub mod {module} {{")
        lines.append("    use super::Bits;")
        for place, start, width in places:
            if not place.lower().startswith("reserved"):
                lines.append(f"    pub const {place.rstrip('_').upper()}: Bits = Bits::new({start}, {width});")
        lines.append("}")
        self.places.append("\n".join(lines))

    def record_text(self, kind: str, public: str, lines: list[str], size: int) -> str:
        # `long` has 4 bytes on Windows
        types = {line.rstrip(",").split(": ", 1)[1].strip("[").split(";")[0] for line in lines}
        has_long = any(self.aliases.get(type_, type_) == "c_ulong" for type_ in types)
        condition = 'all(target_pointer_width = "64", not(windows))' if has_long else 'target_pointer_width = "64"'
        return "\n".join(
            [
                "",
                "#[repr(C)]",
                "#[derive(Clone, Copy)]",
                f"pub {kind} {public} {{",
                *lines,
                "}",
                f"#[cfg({condition})]",
                f"const _: () = assert!(size_of::<{public}>() == {size});",
                "// SAFETY: it has only numbers and pointers, for which zeros are valid.",
                f"unsafe impl Plain for {public} {{}}",
            ]
        )

    def constant(self, name: str) -> str:
        found = self.bindings.constants.get(name)
        if found is None:
            matches = [full for full in self.bindings.constants if full.endswith(f"_{name}")]
            if len(matches) != 1:
                sys.exit(f"constant {name}: {len(matches)} matches")
            found = self.bindings.constants[matches[0]]
        type_, value = found
        text, _, _ = self.type_of(type_)
        return f"pub const {name}: {text} = {value};"

    def output(self, wanted: list[tuple[str, str]], head: list[str]) -> str:
        constants = []
        for kind, name in wanted:
            if kind == "struct":
                self.add_struct(name)
            else:
                constants.append(self.constant(name))
        parts = [*head, "", "use std::ffi::{c_ulong, c_void};", "", "use super::{Bits, Plain};", ""]
        parts += [f"pub type {name} = {text};" for name, text in sorted(self.aliases.items())]
        parts += ["", *constants]
        for name, (lines, size) in self.structs.items():
            parts.append(self.record_text("struct", self.public_name(name), lines, size))
        parts += self.union_texts
        for places in self.places:
            parts += ["", places]
        text = "\n".join(parts) + "\n"
        rest = text.split("use super", 1)[1]
        names = [name for name in ("c_ulong", "c_void") if name in rest]
        used = {0: "", 1: f"use std::ffi::{''.join(names)};\n\n", 2: "use std::ffi::{c_ulong, c_void};\n\n"}[len(names)]
        return text.replace("use std::ffi::{c_ulong, c_void};\n\n", used)


def main() -> None:
    if len(sys.argv) != 3:
        sys.exit(__doc__)
    bindings = Bindings(Path(sys.argv[1]).read_text())
    head, wanted, unions, names = [], [], {}, {}
    for line in Path(sys.argv[2]).read_text().splitlines():
        if line.startswith("#!"):
            head.append(line[2:].strip())
        elif line.strip() and not line.startswith("#"):
            kind, name, *rest = line.split()
            if kind == "union":
                unions[name] = rest
            elif kind == "name":
                names[name] = rest[0]
            else:
                wanted.append((kind, name))
    sys.stdout.write(Writer(bindings, unions, names).output(wanted, head))


if __name__ == "__main__":
    main()
