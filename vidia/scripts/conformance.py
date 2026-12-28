"""Decode the public conformance streams of H.264 and HEVC and compare with the results kept in `tests/conformance.tsv`.

Usage: uv run scripts/conformance.py [check | record] [part of a name ...]

Downloads what is missing (4 GB, kept in `tmp/conformance/`). `check` prints every stream whose pictures are not those of
the table and fails if there is one. `record` writes the table anew for the chosen streams; it proves the pictures by the
samples or their MD5 published with the stream, or else by ffmpeg. Needs `cargo build --release --workspace` first;
VIDIA_BINARY names another build.
"""

import hashlib
import os
import re
import shutil
import subprocess
import sys
import urllib.request
import zipfile
from concurrent.futures import ThreadPoolExecutor
from dataclasses import astuple, dataclass
from pathlib import Path
from typing import IO

ROOT = Path(__file__).resolve().parent.parent
VIDIA = Path(os.environ.get("VIDIA_BINARY", ROOT.parent / "target" / "release" / "vidia"))
CACHE = ROOT / "tmp" / "conformance"
TABLE = ROOT / "tests" / "conformance.tsv"
SERVER = "https://www.itu.int/wftp3/av-arch"
H264 = f"{SERVER}/jvt-site/draft_conformance"
HEVC = f"{SERVER}/jctvc-site/bitstream_exchange/draft_conformance"
SETS = {
    "AVCv1": H264,
    "FRExt": H264,
    "Professional_profiles": H264,
    "HEVC_v1": HEVC,
    "RExt": HEVC,
    "SCC": HEVC,
}
STREAMS = {".264", ".26l", ".avc", ".h264", ".jsv", ".jvt", ".bit", ".bin", ".264patched"}
SAMPLES = {".yuv", ".qcif"}
MD5 = re.compile(rb"\b[0-9a-fA-F]{32}\b")
JOBS = 4
TIMEOUT_SECONDS = 600
# bits of a sample that is written as one byte
BYTE = 8


@dataclass(frozen=True)
class Result:
    """A line of the table."""

    stream: str
    frames: int
    # of the digests that `vidia decode` prints
    digest: str
    # what confirms the pictures: published samples, ffmpeg or nothing
    proof: str


def fetch(url: str, target: Path) -> None:
    part = target.with_name(target.name + ".part")
    with urllib.request.urlopen(url, timeout=TIMEOUT_SECONDS) as response, part.open("wb") as file:
        shutil.copyfileobj(response, file)
    part.rename(target)


def archives(chosen: list[str]) -> list[Path]:
    """All archives of the sets, downloaded where they are missing."""
    found: list[Path] = []
    missing: list[tuple[str, Path]] = []
    for name, base in SETS.items():
        folder = CACHE / "zips" / name
        folder.mkdir(parents=True, exist_ok=True)
        listing = folder / "index.html"
        if not listing.exists():
            fetch(f"{base}/{name}/", listing)
        names = re.findall(r'HREF="[^"]*?([^/"]+\.zip)"', listing.read_text(errors="replace"), re.IGNORECASE)
        for archive in sorted(set(names)):
            if chosen and not any(part in f"{name}/{archive}" for part in chosen):
                continue
            target = folder / archive
            found.append(target)
            if not target.exists():
                missing.append((f"{base}/{name}/{archive}", target))
    with ThreadPoolExecutor(JOBS) as pool:
        for _ in pool.map(lambda job: fetch(*job), missing):
            pass
    return found


def is_digest(name: str) -> bool:
    return name.lower().endswith((".md5", "md5.txt", "md5sum.txt"))


def unpack(archive: Path) -> list[Path]:
    """The streams and what proves them, without the traces, which are huge. Only the last part of a name is trusted."""
    folder = CACHE / "streams" / archive.parent.name / archive.stem
    if not folder.exists():
        part = folder.with_name(folder.name + ".part")
        shutil.rmtree(part, ignore_errors=True)
        part.mkdir(parents=True)
        with zipfile.ZipFile(archive) as contents:
            for entry in contents.infolist():
                name = Path(entry.filename.replace("\\", "/")).name
                is_wanted = Path(name).suffix.lower() in STREAMS | SAMPLES or is_digest(name)
                if entry.is_dir() or name.startswith("._") or not is_wanted:
                    continue
                with contents.open(entry) as source, (part / name).open("wb") as target:
                    shutil.copyfileobj(source, target)
        part.rename(folder)
    return sorted(path for path in folder.iterdir() if path.suffix.lower() in STREAMS)


def md5() -> "hashlib._Hash":
    return hashlib.md5(usedforsecurity=False)


@dataclass(frozen=True)
class Layout:
    """What the header of a Y4M stream says about its pictures."""

    is_narrow: bool
    size: int
    # monochrome pictures are often published with neutral chroma
    neutral: bytes

    @classmethod
    def parse(cls, header: str) -> "Layout":
        fields = {field[0]: field[1:] for field in header.split()[1:]}
        width, height = int(fields["W"]), int(fields["H"])
        chroma, _, depth = re.sub(r"^(mono)", r"\1p", fields["C"]).partition("p")
        bits = int(depth or BYTE)
        luma, half = width * height, (width + 1) // 2
        quarter = half * ((height + 1) // 2)
        plane = {"mono": 0, "420": quarter, "422": half * height}.get(chroma, luma)
        width_of_sample = 1 if bits == BYTE else 2
        grey = (1 << (bits - 1)).to_bytes(width_of_sample, "little")
        return cls(bits == BYTE, (luma + 2 * plane) * width_of_sample, b"" if plane else grey * (2 * quarter))


def sample_digests(source: IO[bytes]) -> set[str]:
    """MD5 of all pictures of a Y4M stream, in the ways published samples are written."""
    layout = Layout(is_narrow=True, size=0, neutral=b"")
    plain, with_chroma, wide, red_first = md5(), md5(), md5(), md5()
    while line := source.readline():
        if line.startswith(b"YUV4MPEG2"):
            layout = Layout.parse(line.decode("ascii"))
            continue
        picture = source.read(layout.size)
        plain.update(picture)
        with_chroma.update(picture + layout.neutral)
        # pictures of GBR are published with the planes of RGB
        last_plane = 2 * len(picture) // 3
        red_first.update(picture[last_plane:] + picture[:last_plane])
        if layout.is_narrow:
            samples = bytearray(2 * len(picture))
            samples[::2] = picture
            wide.update(samples)
    return {digest.hexdigest() for digest in (plain, with_chroma, wide, red_first)}


def published(stream: Path) -> set[str]:
    found: set[str] = set()
    for path in stream.parent.iterdir():
        if is_digest(path.name):
            found.update(digest.decode().lower() for digest in MD5.findall(path.read_bytes()))
        elif path.suffix.lower() in SAMPLES:
            with path.open("rb") as file:
                found.add(hashlib.file_digest(file, md5).hexdigest())
    return found


def is_published(stream: Path) -> bool:
    known = published(stream)
    if not known:
        return False
    command = [str(VIDIA), "decode", "--y4m", "/dev/stdout", str(stream)]
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as process:
        if process.stdout is None:
            return False
        found = sample_digests(process.stdout)
    return not known.isdisjoint(found)


def ffmpeg_frames(stream: Path) -> list[str]:
    command = ["ffmpeg", "-v", "error", "-threads", "1", "-i", str(stream), "-map", "0:v:0"]
    command += ["-fps_mode", "passthrough", "-f", "framemd5", "-"]
    result = subprocess.run(command, capture_output=True, text=True, check=False, timeout=TIMEOUT_SECONDS)
    return [line.split(",")[5].strip() for line in result.stdout.splitlines() if not line.startswith("#")]


def vidia_frames(stream: Path) -> list[str]:
    command = [str(VIDIA), "decode", str(stream)]
    result = subprocess.run(command, capture_output=True, text=True, check=False, timeout=TIMEOUT_SECONDS)
    return [line.split("\t")[2] for line in result.stdout.splitlines()]


def name_of(stream: Path) -> str:
    return stream.relative_to(CACHE / "streams").as_posix()


def judge(stream: Path, *, prove: bool) -> Result:
    frames = vidia_frames(stream)
    proof = ""
    if prove:
        if frames and is_published(stream):
            proof = "published"
        elif frames and frames == ffmpeg_frames(stream):
            proof = "ffmpeg"
        else:
            proof = "none"
    digest = md5()
    digest.update("\n".join(frames).encode())
    return Result(name_of(stream), len(frames), digest.hexdigest(), proof)


def read_table() -> dict[str, Result]:
    if not TABLE.exists():
        return {}
    lines = [line.split("\t") for line in TABLE.read_text().splitlines()[1:]]
    return {name: Result(name, int(frames), digest, proof) for name, frames, digest, proof in lines}


def main() -> None:
    mode, *chosen = [*sys.argv[1:], *(["check"] if len(sys.argv) == 1 else [])]
    if mode not in {"check", "record"}:
        sys.exit(__doc__)
    table = read_table()
    streams = [stream for archive in archives(chosen) for stream in unpack(archive)]
    failures = 0
    with ThreadPoolExecutor(JOBS) as pool:
        for result in pool.map(lambda stream: judge(stream, prove=mode == "record"), streams):
            known = table.get(result.stream)
            is_known = known is not None and (known.frames, known.digest) == (result.frames, result.digest)
            if mode == "record":
                # some proofs were found by hand, as those of streams with planes of different depths
                table[result.stream] = known if is_known and result.proof == "none" else result
                if table[result.stream].proof == "none":
                    print(f"{result.stream}: {result.frames} frames, nothing confirms them")
            elif not is_known:
                failures += 1
                wanted = "nothing known" if known is None else f"{known.frames} wanted, proof: {known.proof}"
                print(f"{result.stream}: other pictures, {result.frames} frames, {wanted}")
    if mode == "record":
        lines = ["\t".join(map(str, astuple(table[name]))) for name in sorted(table)]
        TABLE.write_text("\n".join(["stream\tframes\tdigest\tproof", *lines]) + "\n")
    print(f"{len(streams)} streams, {failures} differ")
    sys.exit(failures > 0)


if __name__ == "__main__":
    main()
