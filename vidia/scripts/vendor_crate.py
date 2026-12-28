"""Import the sources of an unpacked crates.io crate as a module of a decoder, into vendor/<name>.

Usage: uv run scripts/vendor_crate.py <unpacked crate> --into <decoder> [--skip path ...]

The crate becomes the module `crate::decoders::<decoder>::<name>`: paths are rewritten, tests are dropped (their data is not part of the
published crate) and cargo features are resolved to the fixed set in ENABLED_FEATURES. Local changes are made on top in
the tree and listed in the README.md of that vendor directory; to upgrade, import the old and the new version and merge the difference.
"""

import argparse
import re
import shutil
import tomllib
from pathlib import Path

VENDOR = Path(__file__).resolve().parent.parent / "vendor"
ENABLED_FEATURES = {"std"}
TEST_MODULE = re.compile(
    r"^(?:(?:///|#\[)[^\n]*\n)*#\[cfg\(test\)\]\n(?:#\[[^\n]*\]\n)*(?:pub(?:\(crate\))? )?mod \w+ \{\n.*?^\}(?: //[^\n]*)?\n",
    re.MULTILINE | re.DOTALL,
)
FEATURE = re.compile(r'feature\s*=\s*"([^"]+)"')
CRATE_PATH = re.compile(r"(?<![\w$])crate::")
LINTS = "#![allow(warnings, clippy::all, clippy::pedantic, clippy::nursery, clippy::restriction)]"


def resolve_feature(match: re.Match[str]) -> str:
    return "all()" if match.group(1) in ENABLED_FEATURES else "any()"


def convert(source: str, module: str) -> str:
    source = TEST_MODULE.sub("", source)
    source = source.replace("#[cfg(test)]", "#[cfg(any())]")
    source = source.replace("/// ```no_run", "/// ```text")
    source = FEATURE.sub(resolve_feature, source)
    return CRATE_PATH.sub(f"crate::{module}::", source)


def convert_root(source: str) -> str:
    source = re.sub(r"(?:^#\[[^\n]*\]\n)+(?=extern crate)", "", source, flags=re.MULTILINE)
    lines = [
        line for line in source.splitlines() if not line.startswith(("#![", "extern crate", "#[macro_use]", "//!"))
    ]
    return "\n".join(lines)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("crate", type=Path)
    parser.add_argument("--into", required=True, help="decoder below src/decoders/, such as av1")
    parser.add_argument("--skip", nargs="*", default=[], help="files or directories below src/ to leave out")
    args = parser.parse_args()

    package = tomllib.loads((args.crate / "Cargo.toml").read_text())["package"]
    name = package["name"]
    target = VENDOR / name
    if target.exists():
        shutil.rmtree(target)
    source_dir = args.crate / "src"
    for path in sorted(source_dir.rglob("*.rs")):
        relative = path.relative_to(source_dir)
        if any(relative.is_relative_to(skipped) for skipped in args.skip):
            continue
        is_root = relative == Path("lib.rs")
        output = target / ("mod.rs" if is_root else relative)
        output.parent.mkdir(parents=True, exist_ok=True)
        text = convert(path.read_text(), f"decoders::{args.into}::{name}")
        if is_root:
            origin = f"//! {name} {package['version']} ({package['license']}), {package['repository']}"
            text = f"{origin}\n//! Imported by scripts/vendor_crate.py; local changes are listed in the README.md of that vendor directory.\n{LINTS}\n{convert_root(text)}\n"
        output.write_text(text)
    for licence in args.crate.glob("LICENSE*"):
        shutil.copy(licence, target / licence.name)
    print(f"{name} {package['version']} -> {target}")


if __name__ == "__main__":
    main()
