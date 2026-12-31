"""Compare what vidia and audia read in files with what ffprobe and ffmpeg do.

Usage: uv run scripts/compare_files.py [--expect intact|damaged] [--repair DIRECTORY] <file or directory ...>

Prints one line for every difference: verdicts, size, codec, length, number and times of the pictures, their checksums, samples of the
sound. With --repair every damaged file is repaired by both programs into that directory, and the results have to be intact, readable for
ffmpeg and hold the packets of the old file; a second repair must have nothing to do. Needs `cargo build --release --workspace`; made for
the files of `scripts/gstreamer_files.py`, but takes any.
"""

import argparse
import array
import json
import os
import subprocess
import sys
from collections.abc import Collection, Iterator
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path
from typing import Any

BINARIES = Path(os.environ.get("VIDIA_BINARIES", Path(__file__).resolve().parent.parent.parent / "target" / "release"))
VIDIA, AUDIA = str(BINARIES / "vidia"), str(BINARIES / "audia")
TIMEOUT_SECONDS = 120
LENGTH_TOLERANCE = 0.1
TIME_TOLERANCE = 0.0015
SAMPLE_TOLERANCE = 0.02
"""Decoders of lossy sound round differently."""
DITHERED = {"ac3": 0.1, "eac3": 0.1}
"""These fill silent bands with noise of their own."""
PADDING = {"aac": 1024}
"""Samples behind the end that only one of the programs leaves out."""
ROUNDED = {
    "mpeg1video",
    "mpeg2video",
    "mpeg4",
    "mjpeg",
    "h263",
    "flv1",
    "msmpeg4v3",
    "wmv1",
    "wmv2",
    "dvvideo",
    "prores",
    "dnxhd",
}
"""Codecs whose standard lets every decoder round in its own way, so checksums say nothing."""

STREAMS = {".ts", ".m2ts", ".mpg"}

type Json = dict[str, Any]


def run(*command: str) -> subprocess.CompletedProcess[bytes]:
    return subprocess.run(command, capture_output=True, timeout=TIMEOUT_SECONDS, check=False)


def ask(*command: str) -> Json:
    """The JSON object that a program prints about one file."""
    result = run(*command)
    lines = result.stdout.decode(errors="replace").splitlines()
    try:
        return json.loads(lines[0]) if lines else {"error": result.stderr.decode(errors="replace").strip()}
    except json.JSONDecodeError:
        return {"error": lines[0]}


def ffprobe(path: Path) -> Json:
    entries = (
        "stream=index,codec_type,codec_name,width,height,sample_rate,channels,duration,nb_read_packets:format=duration"
    )
    output = run("ffprobe", "-v", "error", "-count_packets", "-show_entries", entries, "-of", "json", str(path)).stdout
    return json.loads(output or b"{}")


def packets_of(path: Path) -> list[tuple[str, ...]]:
    """Kind, size and checksum of every packet, each kind by itself, because a new file may order its streams in another way."""
    entries = "packet=codec_type,size,data_hash"
    output = run(
        "ffprobe",
        "-v",
        "error",
        "-show_packets",
        "-show_data_hash",
        "CRC32",
        "-show_entries",
        entries,
        "-of",
        "csv=p=0",
        str(path),
    )
    # a comma ends the line of a packet with side data
    packets = (tuple(line.rstrip(",").split(",")) for line in output.stdout.decode().splitlines())
    # the notes of FLV are packets of data for ffprobe
    return sorted((packet for packet in packets if packet[0] != "data"), key=lambda packet: packet[0])


def compare_verdicts(path: Path, expected: str, programs: Collection[str] = (VIDIA, AUDIA)) -> Iterator[str]:
    for program in (VIDIA, AUDIA):
        report = ask(program, "check", "--json", str(path))
        verdict = report.get("verdict")
        if verdict == expected or (verdict == "unsupported" and program not in programs):
            continue
        reasons = [problem["message"] for problem in report.get("problems", [])[:2]] + report.get("unsupported", [])
        yield f"{Path(program).name} check: {verdict or report.get('error')} {'; '.join(reasons)}"


def compare_description(path: Path, probe: Json) -> Iterator[str]:
    ours = ask(VIDIA, "probe", "--json", str(path))
    if "tracks" not in ours:
        yield f"probe: {ours.get('error')}"
        return
    streams = probe.get("streams", [])
    for kind in ("video", "audio"):
        their = [stream for stream in streams if stream.get("codec_type") == kind]
        our = [track for track in ours["tracks"] if track["type"] == kind]
        if len(their) != len(our):
            yield f"probe: {len(our)} {kind} tracks, ffprobe has {len(their)}"
        for stream, track in zip(their, our, strict=False):
            fields = ("width", "height") if kind == "video" else ("channels", "sample_rate")
            told = [int(stream.get(field) or 0) for field in fields]
            if told != [track[field] or 0 for field in fields]:
                yield f"probe: {[track[field] for field in fields]}, ffprobe has {told}"
            if track.get("packets") not in {None, int(stream.get("nb_read_packets", 0))}:
                yield f"probe: {track['packets']} packets of {kind}, ffprobe reads {stream.get('nb_read_packets')}"
    length = float(probe.get("format", {}).get("duration") or 0)
    if abs((ours["duration"] or 0) - length) > LENGTH_TOLERANCE:
        yield f"probe: length {ours['duration']}, ffprobe has {length}"


def compare_pictures(path: Path, codec: str) -> Iterator[str]:
    result = run(VIDIA, "decode", str(path))
    ours = [line.split("\t") for line in result.stdout.decode().splitlines()]
    errors = result.stderr.decode(errors="replace").splitlines()
    if errors:
        yield f"decode: {errors[0]}"
    command = ["ffmpeg", "-v", "error", "-threads", "1", "-noautorotate"]
    # vidia counts the times of streams from their beginning
    command += [] if path.suffix in STREAMS else ["-copyts"]
    command += ["-i", str(path), "-map", "0:v:0", "-noautoscale", "-fps_mode", "passthrough"]
    output = run(*command, "-enc_time_base", "1:1000000", "-f", "framemd5", "-").stdout
    theirs = [line.split(",") for line in output.decode().splitlines() if not line.startswith("#")]
    if len(ours) != len(theirs):
        yield f"decode: {len(ours)} pictures, ffmpeg has {len(theirs)}"
    unequal = sum(our[2] != their[5].strip() for our, their in zip(ours, theirs, strict=False))
    if unequal and codec not in ROUNDED:
        yield f"decode: {unequal} of {len(theirs)} pictures differ"
    if ours and len(ours) == len(theirs):
        moved = float(ours[0][0]) - int(theirs[0][1]) / 1e6
        steps = [abs(float(our[0]) - int(their[1]) / 1e6 - moved) for our, their in zip(ours, theirs, strict=True)]
        if max(steps) > TIME_TOLERANCE:
            yield f"decode: times differ by up to {max(steps):.4f} s, first at picture {steps.index(max(steps))}"
        if abs(moved) > TIME_TOLERANCE:
            yield f"decode: the first picture is at {ours[0][0]}, for ffmpeg {int(theirs[0][1]) / 1e6}"


def compare_sound(path: Path, stream: Json) -> Iterator[str]:
    decoded = run(AUDIA, "decode", "--raw", "--format", "f32", "--output", "-", str(path))
    ours = array.array("f", decoded.stdout)
    output = run("ffmpeg", "-v", "error", "-i", str(path), "-map", "0:a:0", "-f", "f32le", "-").stdout
    theirs = array.array("f", output)
    channels = max(int(stream.get("channels") or 1), 1)
    if decoded.returncode != 0:
        yield f"sound: {decoded.stderr.decode(errors='replace').strip()[:200]}"
    codec = stream.get("codec_name", "")
    if abs(len(ours) - len(theirs)) > PADDING.get(codec, 0) * channels:
        yield f"sound: {len(ours) // channels} samples, ffmpeg has {len(theirs) // channels}"
    most = max((abs(our - their) for our, their in zip(ours, theirs, strict=False)), default=0)
    if most > DITHERED.get(codec, SAMPLE_TOLERANCE):
        yield f"sound: samples differ by up to {most:.3f}"


def check_repair(path: Path, directory: Path) -> Iterator[str]:
    """Both programs have to make an intact file of a damaged one."""
    before = packets_of(path)
    for program in (VIDIA, AUDIA):
        name = Path(program).name
        report = ask(program, "check", "--json", str(path))
        if report.get("verdict") != "damaged":
            continue
        folder = directory / f"{path.name}.{name}"
        folder.mkdir(exist_ok=True)
        wanted = ["--only-whole"] if program == VIDIA else []
        answer = ask(program, "repair", *wanted, "--json", "--force", "--output", str(folder), str(path))
        written = sorted(path for path in folder.glob("*") if path.is_file())
        if not written:
            reason = answer.get("reason") or answer.get("result") or answer.get("outcome") or answer
            yield f"{name} repair: nothing written, {reason}"
            continue
        target = written[0]
        for problem in compare_verdicts(target, "intact", [program]):
            yield f"{name} repair, then {problem}"
        again = folder / "again"
        again.mkdir(exist_ok=True)
        ask(program, "repair", "--json", "--output", str(again), str(target))
        if any(again.iterdir()):
            yield f"{name} repair: the second one writes a file again"
        after = packets_of(target)
        if after != before:
            yield f"{name} repair: {len(after)} packets, before {len(before)}, {len(set(after) & set(before))} the same"


def differences(path: Path, expected: str, repaired: Path | None) -> list[str]:
    try:
        probe = ffprobe(path)
        kinds = {stream.get("codec_type"): stream for stream in reversed(probe.get("streams", []))}
        programs = [program for program, kind in ((VIDIA, "video"), (AUDIA, "audio")) if kind in kinds]
        found = list(compare_verdicts(path, expected, programs)) if expected else []
        if repaired:
            return found + list(check_repair(path, repaired))
        found += compare_description(path, probe)
        if "video" in kinds:
            found += compare_pictures(path, kinds["video"].get("codec_name", ""))
        if "audio" in kinds:
            found += compare_sound(path, kinds["audio"])
    except (subprocess.TimeoutExpired, ValueError, IndexError, KeyError) as error:
        return [f"failure: {error!r}"]
    return found


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("paths", type=Path, nargs="+")
    parser.add_argument("--expect", choices=("intact", "damaged", ""), default="intact")
    parser.add_argument("--repair", type=Path)
    parser.add_argument("--jobs", type=int, default=6)
    arguments = parser.parse_args()
    if arguments.repair:
        arguments.repair.mkdir(parents=True, exist_ok=True)
    files = [path for path in arguments.paths if path.is_file()]
    files += [path for directory in arguments.paths for path in sorted(directory.glob("*")) if path.is_file()]
    with ThreadPoolExecutor(arguments.jobs) as executor:
        results = executor.map(lambda path: differences(path, arguments.expect, arguments.repair), files)
        found = list(zip(files, results, strict=True))
    for path, lines in found:
        for line in lines:
            print(f"{path.name}\t{line}")
    print(f"{sum(not lines for _, lines in found)} of {len(files)} files without a difference", file=sys.stderr)


if __name__ == "__main__":
    main()
