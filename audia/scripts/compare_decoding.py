"""Compare what audia and ffmpeg decode from lossless files, for example conformance streams, which are too large for the repository.

Usage: uv run scripts/compare_decoding.py <file or directory> ...

Prints one line for each file: whether the native samples are the same, the exit code of audia and its first message. The MD5 inside of FLAC files is compared as well, because ffmpeg does not get every file right.
"""

import sys
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from programs import build_audia, decode_with_audia, decode_with_ffmpeg, hash_output, native_format

SUFFIXES = {
    ".flac",
    ".wav",
    ".aif",
    ".aiff",
    ".aifc",
    ".caf",
    ".w64",
    ".rf64",
    ".oga",
    ".ogg",
    ".m4a",
    ".wv",
    ".tta",
    ".ape",
}
FLAC_MARKER = b"fLaC"
FLAC_MD5 = slice(26, 42)


def stored_md5(path: Path) -> str | None:
    start = path.open("rb").read(FLAC_MD5.stop)
    digest = start[FLAC_MD5]
    return digest.hex() if start.startswith(FLAC_MARKER) and any(digest) else None


def compare(path: Path) -> tuple[bool, str]:
    raw_format = native_format(path)
    if raw_format is None:
        return False, f"FAIL  {path.name}: not recognized"
    ours = hash_output(decode_with_audia(path))
    stored = stored_md5(path)
    if stored == ours.md5:
        return ours.status == 0, f"MD5   {path.name}: exit {ours.status} {ours.message}"
    bits = int(raw_format.strip("sfle"))
    theirs = hash_output(decode_with_ffmpeg(path, raw_format))
    is_same = theirs.md5 == ours.md5
    label = "SAME " if is_same else "DIFF "
    sizes = "" if is_same else f", {ours.size * 8 // bits} and {theirs.size * 8 // bits} samples"
    note = ", but not the stored MD5" if stored else ""
    return is_same and not stored, f"{label} {path.name}: exit {ours.status} {ours.message}{sizes}{note}"


def main() -> None:
    files: list[Path] = []
    for argument in map(Path, sys.argv[1:]):
        found = sorted(argument.rglob("*")) if argument.is_dir() else [argument]
        files += [path for path in found if not argument.is_dir() or path.suffix.lower() in SUFFIXES]
    if not files:
        sys.exit(__doc__)
    build_audia()
    with ThreadPoolExecutor(8) as pool:
        results = list(pool.map(compare, files))
    for _, line in results:
        print(line)
    good = sum(is_good for is_good, _ in results)
    print(f"{good} of {len(results)} match without a warning")


if __name__ == "__main__":
    main()
