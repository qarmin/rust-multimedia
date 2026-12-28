"""Decode the large corpus with audia and ffmpeg, compare the sound and check every file, which has to be intact.

Usage: uv run scripts/measure_formats.py [part of the name of a format ...]

Writes docs/results/FORMATS.md when all formats are measured. Files of `tmp/corpus/` are kept and used again; delete the directory after changing the generator. The exit code is 1 when a file that audia reads is wrong.
"""

import sys
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
from enum import Enum, auto
from itertools import groupby

import numpy as np
from large_corpus import FORMATS, CorpusFile, files_of, generate
from programs import (
    EXIT_GOOD,
    EXIT_UNSUPPORTED,
    LIBOPUS,
    LIBSPEEX,
    ROOT,
    audia,
    build_audia,
    decode_with_audia,
    decode_with_ffmpeg,
    floats,
    hash_output,
    native_format,
    signal_to_noise,
    spectrum,
)

RESULT = ROOT / "docs" / "results" / "FORMATS.md"
LEAST_SNR = 40.0
SIDES_FIRST = {".aiff", ".aifc"}
"""ffmpeg leaves 7.1 in the order of the file, which has the sides in front of the back; audia always has the order of WAV."""
SIDES_LAST = ["-af", "aformat=sample_fmts=dblp,channelmap=map=0|1|2|3|6|7|4|5:channel_layout=7.1"]
"""Planar, because ffmpeg otherwise turns packed doubles into integers for `channelmap`. Every other format fits into doubles."""
PADDED = {".m4a", ".mov", ".mp4", ".ts", ".w64", ".wav"}
OTHER_NOISE = ["-cons_noisegen", "1"]
"""Lets ffmpeg start its noise for AC-3 anew in every frame."""
NOISE_MARGIN = 3.0
AC3_DELAY = 256
SAFE_FROM_WRAPPING = 0.999
"""At full scale a single step of rounding decides."""
SPEEX_DELAYS = {8000: 40, 16000: 143, 32000: 349}
INTRO = f"""# Formats

Written by `just corpus`: files with many settings, sample rates and channels, made with ffmpeg and decoded by both programs. Each holds 2.5 seconds: a melody with attacks, a sweep, noise, a click in silence and a clipped tone. Lossless sound is right when every sample is the same, lossy sound when its length is the same and the difference to the decoder of ffmpeg is at least {LEAST_SNR:.0f} dB below the sound. "intact" counts the files in which `check` finds nothing.

No free encoder of HE-AAC is at hand. `scripts/he_aac.py` adds random but legal descriptions of high frequencies (v1) and of stereo (v2) to AAC-LC of ffmpeg, so the sound is strange but uses most of the format. The first frame of v2, where ffmpeg begins the stereo in another way, makes its least ratio.

AC-3 fills lines without a value with noise, which every decoder makes in its own way, and in loud noise with many channels this is much. So the ratio is compared with the one between two runs of ffmpeg with different noise: it may be {NOISE_MARGIN:.0f} dB less at most where that one is below {LEAST_SNR:.0f} dB. "to other noise" is the least difference of the two ratios, near 0 when nothing but the noise differs.

Nellymoser gives lines without a value a random sign, so only the sizes of its lines are compared, not their signs. The decoders of ffmpeg for SBC and Speex (`libspeex`) make integers of 16 bits, so our sound is limited to their range before it is compared. In stereo `libspeex` lets sound beyond that range wrap around, which is heard as crackling, so those moments (up to 7 % of these loud files) are left out of the comparison of Speex.

| format | files | right | intact | least SNR |
|---|---|---|---|---|
"""


class State(Enum):
    RIGHT = auto()
    WRONG = auto()
    UNSUPPORTED = auto()


@dataclass(frozen=True)
class Result:
    file: CorpusFile
    state: State
    is_intact: bool = False
    snr: float | None = None
    """For formats with noise what is more than between two kinds of noise."""
    plain_snr: float | None = None
    note: str = ""


@dataclass(frozen=True)
class Comparison:
    is_right: bool
    note: str
    snr: float | None = None
    plain_snr: float | None = None


def compare_lossless(file: CorpusFile) -> Comparison:
    raw_format = native_format(file.path)
    if raw_format is None:
        return Comparison(is_right=False, note="cannot be opened")
    ours = hash_output(decode_with_audia(file.path))
    filters = SIDES_LAST if file.layout == "7.1" and file.path.suffix in SIDES_FIRST else None
    theirs = hash_output(decode_with_ffmpeg(file.path, raw_format, filters=filters))
    note = f"{ours.size} and {theirs.size} bytes {ours.message}"
    return Comparison(ours.size > 0 and ours.status == EXIT_GOOD and ours.md5 == theirs.md5, note)


def compare_lossy(file: CorpusFile) -> Comparison:
    ours, message = floats(decode_with_audia(file.path, "--format", "f32"), file.channels)
    decoder = LIBOPUS if file.format.is_opus else LIBSPEEX if file.format.is_speex else None
    theirs, _ = floats(decode_with_ffmpeg(file.path, "f32le", decoder), file.channels)
    theirs = theirs[file.format.played_delay :]
    other_noise = None
    if file.format.has_noise:
        other_noise, _ = floats(decode_with_ffmpeg(file.path, "f32le", OTHER_NOISE), file.channels)
        if file.path.suffix == ".mka":
            # ffmpeg plays the delay of the transform.
            theirs, other_noise = theirs[AC3_DELAY:], other_noise[AC3_DELAY:]
        elif file.path.suffix in PADDED and len(ours) == file.samples - AC3_DELAY:
            # In MP4 it cuts the delay off twice when it writes the length.
            theirs, other_noise = theirs[: len(ours)], other_noise[: len(ours)]
    if file.path.suffix == ".spx":
        # ffmpeg plays the delay of the encoder, and nothing for frames that the last packet leaves out.
        theirs = theirs[SPEEX_DELAYS[file.rate] :]
        theirs = np.pad(theirs, ((0, max(0, len(ours) - len(theirs))), (0, 0)))
    if file.path.suffix in PADDED and len(ours) == file.samples:
        # ffmpeg plays the padding of the encoder at the end.
        theirs = theirs[: len(ours)]
    if len(ours) != len(theirs) or len(ours) == 0:
        return Comparison(is_right=False, note=f"{len(ours)} and {len(theirs)} samples {message}")
    if file.format.is_speex and file.channels > 1:
        # libspeex lets loud stereo wrap around in 16 bits instead of limiting it.
        fits = (abs(ours) < SAFE_FROM_WRAPPING).all(axis=1)
        ours, theirs = ours[fits], theirs[fits]
    if file.format.is_clipped:
        ours = ours.clip(-1, 1)
    if file.format.has_random_signs:
        ours, theirs = abs(spectrum(ours)), abs(spectrum(theirs))
    snr = signal_to_noise(theirs, ours)
    plain_snr = None
    least = LEAST_SNR
    if other_noise is not None:
        noise_snr = signal_to_noise(theirs, other_noise)
        least = min(LEAST_SNR, noise_snr - NOISE_MARGIN)
        plain_snr = snr - noise_snr if least < LEAST_SNR else None
    return Comparison(snr >= least and not message, f"SNR {snr:.1f} dB {message}", snr, plain_snr)


def measure(file: CorpusFile) -> Result:
    checked = audia("check", file.path)
    if checked.returncode == EXIT_UNSUPPORTED:
        return Result(file, State.UNSUPPORTED)
    comparison = compare_lossy(file) if file.format.is_lossy else compare_lossless(file)
    note = comparison.note
    is_intact = checked.returncode == EXIT_GOOD
    if not is_intact:
        note = f"{note}; {checked.stdout.decode(errors='replace').strip()}"
    return Result(
        file, State.RIGHT if comparison.is_right else State.WRONG, is_intact, comparison.snr, comparison.plain_snr, note
    )


def row(name: str, results: list[Result]) -> str:
    supported = [result for result in results if result.state != State.UNSUPPORTED]
    if not supported:
        return f"| {name} | {len(results)} | not supported yet | | |"
    right = sum(result.state == State.RIGHT for result in results)
    intact = sum(result.is_intact for result in results)
    ratios = [result.snr for result in results if result.snr is not None]
    plain = [result.plain_snr for result in results if result.plain_snr is not None]
    least = f"{min(ratios):.0f} dB" if ratios else ""
    if plain:
        is_noise = results[0].file.format.has_noise
        least += f", {min(plain):+.1f} dB to other noise" if is_noise else f", unfiltered {min(plain):.0f} dB"
    if len(supported) < len(results):
        right = f"{right}, {len(results) - len(supported)} not supported"
    return f"| {name} | {len(results)} | {right} | {intact} | {least} |"


def main() -> None:
    filters = sys.argv[1:]
    formats = [chosen for chosen in FORMATS if not filters or any(part in chosen.name for part in filters)]
    build_audia()
    for failure in generate(formats):
        print(f"ffmpeg cannot write {failure}")
    files = [file for chosen in formats for file in files_of(chosen) if file.path.exists()]
    with ThreadPoolExecutor() as pool:
        results = list(pool.map(measure, files))
    rows = [row(name, list(group)) for name, group in groupby(results, lambda result: result.file.format.name)]
    print("\n".join(rows))
    bad = [result for result in results if result.state != State.UNSUPPORTED]
    bad = [result for result in bad if result.state == State.WRONG or not result.is_intact]
    for result in bad:
        print(f"WRONG {result.file.path.relative_to(ROOT)}: {result.note}")
    if not filters:
        RESULT.write_text(INTRO + "\n".join(rows) + "\n")
    sys.exit(bool(bad))


if __name__ == "__main__":
    main()
