"""Fill `fuzz/corpus/` with seeds made from the generated samples.

Usage: uv run scripts/fuzz_seeds.py

The targets that read files get the smallest samples of every folder, `decode` gets their packets in its own format, for
which `ffmpeg` cuts them out.
"""

import json
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORPUS = ROOT / "tests" / "corpus"
SEEDS = ROOT / "fuzz" / "corpus"
SIDE_FILES = {".packets", ".frames", ".blocks"}
MAX_BYTES = 60_000
MAX_PACKETS = 6
MARKER = b"PACK"
# bytes between the offset ffprobe tells and the data; the containers left out keep packets in pieces
FRAME_HEADERS = {".mp4": 0, ".mov": 0, ".avi": 0, ".dv": 0, ".mkv": 4, ".webm": 4, ".ivf": 12, ".h264": 0, ".hevc": 0}
# in the order of the target
CODECS = [
    "h264",
    "hevc",
    "av1",
    "vp8",
    "vp9",
    "mpeg1video",
    "mpeg2video",
    "mpeg4",
    "h263",
    "flv1",
    "mjpeg",
    "wmv3",
    "vc1",
    "msmpeg4v1",
    "msmpeg4v2",
    "msmpeg4v3",
    "wmv1",
    "theora",
    "ffv1",
    "prores",
    "dnxhd",
    "vp3",
    "wmv2",
    "dvvideo",
]
# asks the target to decode a second time, on several threads
ON_THREADS = 0x80
CODECS_WITH_THREADS = {"h264", "hevc", "av1", "ffv1", "prores", "dnxhd", "dvvideo"}


def configuration(path: Path) -> tuple[str, bytes]:
    probe = ["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=codec_name,extradata"]
    result = subprocess.run(
        [*probe, "-show_data", "-of", "json", str(path)], check=True, capture_output=True, text=True
    )
    stream = json.loads(result.stdout)["streams"][0]
    lines = stream.get("extradata", "").strip().splitlines()
    data = "".join(line.split(": ", 1)[1].split("  ", 1)[0] for line in lines if ": " in line)
    return stream["codec_name"], bytes.fromhex(data.replace(" ", ""))


def decoder_seed(path: Path) -> bytes | None:
    codec, config = configuration(path)
    if codec not in CODECS:
        return None
    data = path.read_bytes()
    header = FRAME_HEADERS[path.suffix]
    packets = []
    for line in path.with_name(path.name + ".packets").read_text().splitlines():
        stream, _, _, size, offset, _ = line.split("\t")
        if stream == "0" and offset != "-" and len(packets) < MAX_PACKETS:
            packets.append(data[int(offset) + header :][: int(size)])
    choice = CODECS.index(codec) | (ON_THREADS if codec in CODECS_WITH_THREADS else 0)
    return bytes([choice]) + MARKER.join([config, *packets])


def main() -> None:
    for target in ("demux", "check", "repair", "trim", "text", "decode"):
        (SEEDS / target).mkdir(parents=True, exist_ok=True)
    samples = [path for path in sorted(CORPUS.glob("*/*")) if path.suffix not in SIDE_FILES]
    for path in samples:
        name = f"{path.parent.name}_{path.name}"
        if path.stat().st_size <= MAX_BYTES:
            for target in ("demux", "check", "repair", "trim", "text"):
                (SEEDS / target / name).write_bytes(path.read_bytes())
        if (
            path.suffix in FRAME_HEADERS
            and path.with_name(path.name + ".packets").exists()
            and (seed := decoder_seed(path))
        ):
            (SEEDS / "decode" / name).write_bytes(seed)


if __name__ == "__main__":
    main()
