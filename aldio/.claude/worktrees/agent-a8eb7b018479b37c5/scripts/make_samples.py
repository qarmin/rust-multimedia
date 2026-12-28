"""Generate the synthetic test corpus with ffmpeg: short generated sounds and what ffmpeg decodes from them.

Usage: uv run scripts/make_samples.py [name filter ...]

Next to every sample `x` a file `x.json` holds what the library has to find, so that the tests need no external program: the codec, the format, the number of samples of one channel, the MD5 of the native samples (interleaved, little endian, integers signed in the fewest whole bytes) and the number of problems of damaged samples.
Lossy sound cannot be compared by its bits. Its samples have no MD5 but a file `x.expected.flac` with the sound that ffmpeg decodes, rounded to 16 bits.
Samples below `unsupported/` only check that a missing codec is reported as such.
"""

import hashlib
import json
import random
import re
import struct
import subprocess
import sys
import tempfile
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from functools import partial
from pathlib import Path

import g726
import monkeys_audio
import musepack
from he_aac import with_high_bands
from wavpack_hybrid import hybrid

CORPUS = Path(__file__).resolve().parent.parent / "tests" / "corpus"
BIT_EXACT = ["-map_metadata", "-1", "-fflags", "+bitexact", "-flags:a", "+bitexact"]
DATA_HEADER = b"data"
UNKNOWN_SIZE = 0xFFFFFFFF
EXPECTED_SOUND = ".expected.flac"


def sound(rate: int = 44100, layout: str = "stereo", seconds: float = 0.2) -> list[str]:
    """Two tones and noise, different in each channel, so that every bit of a sample is used."""
    channels = {"mono": 1, "stereo": 2, "5.1": 6}[layout]
    expressions = [
        f"0.5*sin(2*PI*{330 + 110 * index}*t)+0.2*sin(2*PI*{2100 + 300 * index}*t)+0.2*random({index})-0.1"
        for index in range(channels)
    ]
    graph = f"aevalsrc={'|'.join(expressions)}:s={rate}:c={layout}:d={seconds}"
    return ["-f", "lavfi", "-i", graph]


def low_sound(rate: int, layout: str, seconds: float = 0.4) -> list[str]:
    """Low tones that begin again and again, different in each channel, like speech."""
    channels = {"mono": 1, "stereo": 2, "quad": 4}[layout]
    expressions = [
        f"0.6*exp(-15*mod(t,0.09))*sin(2*PI*{120 + 40 * index}*t*(1+t))+0.02*random({index})-0.01"
        for index in range(channels)
    ]
    graph = f"aevalsrc='{'|'.join(expressions)}':s={rate}:c={layout}:d={seconds}"
    return ["-f", "lavfi", "-i", graph]


def sound_with_pauses(rate: int, seconds: float = 1.0) -> list[str]:
    """Like `low_sound`, but the second part is silent."""
    graph = f"aevalsrc='0.6*exp(-15*mod(t,0.09))*sin(2*PI*120*t*(1+t))*lt(t,{0.4 * seconds})+0.001*random(0)':s={rate}:c=mono:d={seconds}"
    return ["-f", "lavfi", "-i", graph]


def coarse_sound() -> list[str]:
    """One silent channel and one whose low bits are never used."""
    return ["-f", "lavfi", "-i", "aevalsrc=0|round(100*sin(2*PI*330*t))/128:s=16000:c=stereo:d=0.2"]


def data_position(wav: bytes) -> int:
    """Offset of the first byte of sound in a file written by ffmpeg."""
    return wav.index(DATA_HEADER, 12) + 8


def with_data_size(wav: bytes, riff_size: int, data_size: int) -> bytes:
    start = data_position(wav)
    size = struct.Struct("<I")
    return wav[:4] + size.pack(riff_size) + wav[8 : start - 4] + size.pack(data_size) + wav[start:]


def never_finished(wav: bytes) -> bytes:
    return with_data_size(wav, 0, 0)


def written_to_a_pipe(wav: bytes) -> bytes:
    return with_data_size(wav, UNKNOWN_SIZE, UNKNOWN_SIZE)


def cut_short(wav: bytes) -> bytes:
    start = data_position(wav)
    return wav[: start + (len(wav) - start) // 8 * 4]


def with_text_after_odd_sound(wav: bytes) -> bytes:
    """Drops a byte of the sound, which has one for each sample, and adds a list of texts without padding in front of it."""
    start = data_position(wav)
    sound_bytes = wav[start:]
    sound_bytes = sound_bytes[: len(sound_bytes) - 1 - len(sound_bytes) % 2]
    text = b"INFOINAM" + struct.pack("<I", 6) + b"aldio\0"
    chunks = sound_bytes + b"LIST" + struct.pack("<I", len(text)) + text
    changed = with_data_size(wav[:start] + chunks, 0, len(sound_bytes))
    return changed[:4] + struct.pack("<I", len(changed) - 8) + changed[8:]


def rf64_never_finished(wav: bytes) -> bytes:
    long_sizes = wav.index(b"ds64") + 8
    return wav[:long_sizes] + bytes(24) + wav[long_sizes + 24 :]


def wave64_with_sizes(riff_size: int, data_size: int) -> Callable[[bytes], bytes]:
    def change(w64: bytes) -> bytes:
        size = struct.Struct("<Q")
        start = w64.index(DATA_HEADER) + 24
        return w64[:16] + size.pack(riff_size) + w64[24 : start - 8] + size.pack(data_size) + w64[start:]

    return change


def aiff_never_finished(aiff: bytes) -> bytes:
    frames = aiff.index(b"COMM") + 10
    sound_size = aiff.index(b"SSND") + 4
    zero = bytes(4)
    return aiff[:4] + zero + aiff[8:frames] + zero + aiff[frames + 4 : sound_size] + zero + aiff[sound_size + 4 :]


def aiff_with_sound_first(aiff: bytes) -> bytes:
    """Chunks may come in any order. The sound gets an offset, so that it starts behind bytes to be skipped."""
    common, sound_chunk = aiff.index(b"COMM"), aiff.index(b"SSND")
    samples = aiff[sound_chunk + 16 :]
    body = struct.pack(">II", 6, 512) + bytes(6) + samples
    chunks = b"SSND" + struct.pack(">I", len(body)) + body + aiff[common:sound_chunk]
    return aiff[:4] + struct.pack(">I", 4 + len(chunks)) + aiff[8:12] + chunks


def cut_aiff(aiff: bytes) -> bytes:
    return aiff[: len(aiff) // 3 * 2 + 1]


def big_endian(wav: bytes) -> bytes:
    """RIFX from a file with 16 bits for each sample and a format chunk of 16 bytes."""
    start = data_position(wav)
    fields = struct.unpack("<HHIIHH", wav[20:36])
    samples = memoryview(wav[start:]).cast("H")
    header = b"RIFX" + struct.pack(">I", len(wav) - 8) + b"WAVEfmt " + struct.pack(">IHHIIHH", 16, *fields)
    swapped = struct.pack(f">{len(samples)}H", *samples)
    return header + DATA_HEADER + struct.pack(">I", len(swapped)) + swapped


def flac_frames(flac: bytes) -> list[int]:
    """Offsets of the frames of a file whose frames all have the same length."""
    position = 4
    while True:
        is_last = flac[position] >= 0x80
        position += 4 + int.from_bytes(flac[position + 1 : position + 4])
        if is_last:
            break
    start = flac[position : position + 3]
    frames = []
    while position >= 0:
        frames.append(position)
        position = flac.find(start, position + 1)
    return frames


def flac_from_a_pipe(flac: bytes) -> bytes:
    """Without the number of samples and the MD5, which an encoder writes at the end."""
    lengths = 8 + 13
    return flac[:lengths] + bytes([flac[lengths] & 0xF0]) + bytes(4 + 16) + flac[lengths + 21 :]


def piece_of_flac(flac: bytes) -> bytes:
    """As received by somebody who joins a stream later."""
    return flac[flac_frames(flac)[3] :]


def between_tags(sound_file: bytes) -> bytes:
    id3v2 = b"ID3\x04\0\0\0\0\x01\x00" + bytes(128)
    ape_item = struct.pack("<II", 5, 0) + b"Title\0aldio"
    ape = b"APETAGEX" + struct.pack("<IIIIQ", 2000, len(ape_item) + 32, 1, 0, 0)
    return id3v2 + sound_file + ape_item + ape + b"TAG" + bytes(125)


def mpeg_frames(mp3: bytes) -> list[int]:
    """Offsets of the frames of a file that has one bit rate and no tags."""
    padding = 2
    start = (mp3[0], mp3[1], mp3[2] & ~padding)
    return [place for place in range(len(mp3) - 2) if (mp3[place], mp3[place + 1], mp3[place + 2] & ~padding) == start]


def free_format(mp3: bytes) -> bytes:
    """The bit rate 0 tells that the length of a frame is the distance to the next one."""
    changed = bytearray(mp3)
    for frame in mpeg_frames(mp3):
        changed[frame + 2] &= 0x0F
    return bytes(changed)


def layer_1(_: bytes) -> bytes:
    """Frames of layer I at 32 kHz with 384 kbit/s, for which ffmpeg has no encoder: every band gets random samples of random precision."""
    frame_bytes, bands, slots = 576, 32, 12
    header = "1111 1111 1111 1111 1100 1000 00 00 0000"
    source = random.Random(1)
    frames = bytearray()
    for _frame in range(12):
        widths = [[source.choice((0, 0, 2, 3, 5, 9)) for _channel in range(2)] for _band in range(bands)]
        used = [width for band in widths for width in band if width]
        bits = [header.replace(" ", "")]
        bits += [f"{max(width - 1, 0):04b}" for band in widths for width in band]
        bits += [f"{source.randrange(12, 40):06b}" for _width in used]
        bits += [f"{source.randrange((1 << width) - 1):0{width}b}" for _slot in range(slots) for width in used]
        text = "".join(bits).ljust(8 * frame_bytes, "0")
        frames += int(text, 2).to_bytes(frame_bytes)
    return bytes(frames)


def ogg_checksum(data: bytes | bytearray) -> int:
    crc = 0
    for byte in data:
        crc ^= byte << 24
        for _bit in range(8):
            crc = (crc << 1 ^ (0x04C11DB7 if crc >> 31 else 0)) & 0xFFFFFFFF
    return crc


def with_serial(ogg: bytes, serial: int) -> bytes:
    """Pages of another stream, with new checksums."""
    changed = bytearray(ogg)
    start = 0
    while start < len(changed):
        segments = changed[start + 26]
        end = start + 27 + segments + sum(changed[start + 27 : start + 27 + segments])
        changed[start + 14 : start + 18] = struct.pack("<I", serial)
        changed[start + 22 : start + 26] = bytes(4)
        changed[start + 22 : start + 26] = struct.pack("<I", ogg_checksum(changed[start:end]))
        start = end
    return bytes(changed)


def pages_of(ogg: bytes) -> list[bytearray]:
    pages, start = [], 0
    while start < len(ogg):
        segments = ogg[start + 26]
        end = start + 27 + segments + sum(ogg[start + 27 : start + 27 + segments])
        pages.append(bytearray(ogg[start:end]))
        start = end
    return pages


def with_more_headers(speex: bytes) -> bytes:
    """Speex with two packets behind the comments that nobody knows, as its header allows."""
    head, comments, *rest = pages_of(speex)
    first_packet = 28
    head[first_packet + 68 : first_packet + 72] = struct.pack("<I", 2)
    unknown = [b"first one", b"second one, longer"]
    lengths = bytes(len(packet) for packet in unknown)
    more = bytearray(comments[:26] + bytes([len(lengths)]) + lengths + b"".join(unknown))
    pages = [head, comments, more, *rest]
    for number, page in enumerate(pages):
        page[18:22] = struct.pack("<I", number)
        page[22:26] = bytes(4)
        page[22:26] = struct.pack("<I", ogg_checksum(page))
    return b"".join(pages)


def played_twice(ogg: bytes) -> bytes:
    """A chain of two streams."""
    return ogg + with_serial(ogg, 77)


@dataclass(frozen=True)
class Sample:
    path: str
    source: list[str]
    options: list[str] = field(default_factory=list)
    """Changes the file that ffmpeg wrote."""
    change: Callable[[bytes], bytes] | None = None
    problems: int = 0
    channels: int = 0
    """Set when ffmpeg makes more channels than there are."""
    codec_after_change: str = ""
    """Set when ffmpeg misreads the changed file: the original describes the sound, this is the codec of the changed one."""


WAV = [
    Sample("wav/u8_mono_8000.wav", sound(8000, "mono"), ["-c:a", "pcm_u8"]),
    Sample("wav/s16_stereo.wav", sound(), ["-c:a", "pcm_s16le"]),
    Sample("wav/s24_stereo_96000.wav", sound(96000, seconds=0.1), ["-c:a", "pcm_s24le"]),
    Sample("wav/s32_mono.wav", sound(layout="mono"), ["-c:a", "pcm_s32le"]),
    Sample("wav/f32_stereo.wav", sound(seconds=0.1), ["-c:a", "pcm_f32le"]),
    Sample("wav/f64_mono.wav", sound(layout="mono", seconds=0.1), ["-c:a", "pcm_f64le"]),
    Sample("wav/alaw_mono_8000.wav", sound(8000, "mono"), ["-c:a", "pcm_alaw"]),
    Sample("wav/mulaw_stereo_8000.wav", sound(8000), ["-c:a", "pcm_mulaw"]),
    Sample("wav/s16_surround.wav", sound(16000, "5.1"), ["-c:a", "pcm_s16le"]),
    Sample("wav/s16_big_endian.wav", sound(16000), ["-c:a", "pcm_s16le"], big_endian, codec_after_change="pcm_s16be"),
    Sample("wav/s16_from_pipe.wav", sound(16000), ["-c:a", "pcm_s16le"], written_to_a_pipe),
    Sample("wav/u8_odd_with_text.wav", sound(8000, "mono"), ["-c:a", "pcm_u8"], with_text_after_odd_sound),
    Sample("wav/s16_rf64.wav", sound(16000), ["-c:a", "pcm_s16le", "-rf64", "always"]),
    Sample(
        "wav/s16_rf64_never_finished.wav",
        sound(16000),
        ["-c:a", "pcm_s16le", "-rf64", "always"],
        rf64_never_finished,
        problems=1,
        codec_after_change="pcm_s16le",
    ),
    Sample("wav/s24_wave64.w64", sound(16000, "mono", 0.1), ["-c:a", "pcm_s24le"]),
    Sample("wav/f32_wave64.w64", sound(16000, seconds=0.1), ["-c:a", "pcm_f32le"]),
    Sample(
        "wav/s16_wave64_from_pipe.w64",
        sound(8000),
        ["-c:a", "pcm_s16le"],
        wave64_with_sizes(2**64 - 1, 2**63 - 1),
        codec_after_change="pcm_s16le",
    ),
    Sample(
        "wav/s16_wave64_never_finished.w64",
        sound(8000),
        ["-c:a", "pcm_s16le"],
        wave64_with_sizes(0, 0),
        problems=1,
        codec_after_change="pcm_s16le",
    ),
    Sample("wav/s16_never_finished.wav", sound(16000), ["-c:a", "pcm_s16le"], never_finished, problems=1),
    Sample("wav/s16_cut_short.wav", sound(16000), ["-c:a", "pcm_s16le"], cut_short, problems=1),
]

AIFF = [
    Sample("aiff/s8_mono_8000.aiff", sound(8000, "mono"), ["-c:a", "pcm_s8"]),
    Sample("aiff/s16_stereo.aiff", sound(), ["-c:a", "pcm_s16be"]),
    Sample("aiff/s16_little_endian.aifc", sound(16000), ["-c:a", "pcm_s16le", "-f", "aiff"]),
    Sample("aiff/s16_surround.aiff", sound(16000, "5.1"), ["-c:a", "pcm_s16be"]),
    Sample("aiff/s24_stereo_96000.aiff", sound(96000, seconds=0.1), ["-c:a", "pcm_s24be"]),
    Sample("aiff/s32_mono.aiff", sound(layout="mono"), ["-c:a", "pcm_s32be"]),
    Sample("aiff/f32_stereo.aifc", sound(seconds=0.1), ["-c:a", "pcm_f32be", "-f", "aiff"]),
    Sample("aiff/f64_mono.aifc", sound(layout="mono", seconds=0.1), ["-c:a", "pcm_f64be", "-f", "aiff"]),
    Sample("aiff/alaw_mono_8000.aifc", sound(8000, "mono"), ["-c:a", "pcm_alaw", "-f", "aiff"]),
    Sample("aiff/mulaw_stereo_8000.aifc", sound(8000), ["-c:a", "pcm_mulaw", "-f", "aiff"]),
    Sample(
        "aiff/s16_sound_first.aiff",
        sound(16000),
        ["-c:a", "pcm_s16be"],
        aiff_with_sound_first,
        codec_after_change="pcm_s16be",
    ),
    Sample(
        "aiff/s16_never_finished.aiff",
        sound(16000),
        ["-c:a", "pcm_s16be"],
        aiff_never_finished,
        problems=1,
        codec_after_change="pcm_s16be",
    ),
    Sample("aiff/s16_cut_short.aiff", sound(16000), ["-c:a", "pcm_s16be"], cut_aiff, problems=1),
]

NO_PADDING = ["-metadata_header_padding", "0"]
FLAC_16 = ["-sample_fmt", "s16", *NO_PADDING]
FLAC_24 = ["-sample_fmt", "s32", "-bits_per_raw_sample", "24", *NO_PADDING]
FLAC_32 = ["-sample_fmt", "s32", "-bits_per_raw_sample", "32", "-strict", "experimental", *NO_PADDING]
FLAC_SHORT = [*FLAC_16, "-frame_size", "512"]
FLAC = [
    Sample("flac/s16_stereo.flac", sound(), FLAC_16),
    Sample("flac/s16_mono_fixed.flac", sound(8000, "mono"), [*FLAC_SHORT, "-lpc_type", "fixed"]),
    Sample("flac/s16_left_side.flac", sound(16000), [*FLAC_SHORT, "-ch_mode", "left_side"]),
    Sample("flac/s16_side_right.flac", sound(16000), [*FLAC_SHORT, "-ch_mode", "right_side"]),
    Sample("flac/s16_mid_side.flac", sound(16000), [*FLAC_SHORT, "-ch_mode", "mid_side"]),
    Sample(
        "flac/s16_long_predictors.flac",
        sound(22050, "mono"),
        [*FLAC_16, "-min_prediction_order", "17", "-max_prediction_order", "32"],
    ),
    Sample("flac/s16_silent_and_coarse.flac", coarse_sound(), FLAC_SHORT),
    Sample("flac/s16_surround.flac", sound(16000, "5.1"), [*FLAC_16, "-compression_level", "0"]),
    Sample("flac/s24_stereo_96000.flac", sound(96000, seconds=0.1), [*FLAC_24, "-compression_level", "12"]),
    Sample("flac/s32_left_side.flac", sound(16000), [*FLAC_32, "-ch_mode", "left_side"]),
    Sample("flac/s32_side_right.flac", sound(16000), [*FLAC_32, "-ch_mode", "right_side"]),
    Sample("flac/s32_mid_side.flac", sound(16000), [*FLAC_32, "-ch_mode", "mid_side"]),
    Sample("flac/s16_from_pipe.flac", sound(16000), FLAC_SHORT, flac_from_a_pipe),
    Sample("flac/s16_piece_of_stream.flac", sound(16000), FLAC_SHORT, piece_of_flac),
    Sample("flac/s16_between_tags.flac", sound(16000), FLAC_SHORT, between_tags),
]

LAME = ["-c:a", "libmp3lame"]
NO_INFO = ["-write_xing", "0", "-id3v2_version", "0"]
MPEG = [
    Sample("mpeg/l3_vbr_stereo.mp3", sound(), [*LAME, "-q:a", "2", "-joint_stereo", "0"]),
    Sample("mpeg/l3_128k_joint.mp3", sound(), [*LAME, "-b:a", "128k"]),
    Sample("mpeg/l3_40k_mono.mp3", sound(32000, "mono"), [*LAME, "-b:a", "40k", *NO_INFO]),
    Sample("mpeg/l3_mpeg_2.mp3", sound(22050), [*LAME, "-b:a", "48k"]),
    Sample("mpeg/l3_mpeg_2_5.mp3", sound(8000, "mono"), [*LAME, "-b:a", "16k"]),
    Sample(
        "mpeg/l3_between_tags.mp3",
        sound(16000),
        [*LAME, "-b:a", "32k", "-id3v2_version", "0"],
        between_tags,
        codec_after_change="mp3",
    ),
    Sample(
        "mpeg/l3_free_format.mp3",
        sound(48000),
        [*LAME, "-b:a", "96k", *NO_INFO],
        free_format,
        codec_after_change="mp3",
    ),
    Sample("mpeg/l2_stereo.mp2", sound(48000), ["-c:a", "mp2", "-b:a", "192k"]),
    Sample("mpeg/l2_mpeg_2_mono.mp2", sound(16000, "mono"), ["-c:a", "mp2", "-b:a", "32k"]),
    Sample("mpeg/l1_stereo.mp1", sound(32000, seconds=0.01), ["-f", "mp2"], layer_1),
]

AAC = ["-c:a", "aac", "-aac_pns", "0"]
"""Without bands of noise, for which every decoder makes its own random numbers."""
HE_CORE_MONO = (sound(22050, "mono", 0.6), [*AAC, "-b:a", "32k", "-f", "adts"])
HE_CORE_FOR_STEREO = (HE_CORE_MONO[0], [*HE_CORE_MONO[1], "-af", "adelay=100"])
"""Silent at first, where ffmpeg fades the parameters of stereo in from nothing instead of from equal channels."""
HE_CORE_STEREO = (sound(22050, "stereo", 0.6), [*AAC, "-b:a", "40k", "-f", "adts"])
AAC_SAMPLES = [
    Sample("aac/64k_stereo.aac", sound(), [*AAC, "-b:a", "64k"]),
    Sample("aac/32k_mono_8000.aac", sound(8000, "mono", 0.5), [*AAC, "-b:a", "24k"]),
    Sample("aac/200k_surround.aac", sound(48000, "5.1", 0.15), [*AAC, "-b:a", "200k"]),
    Sample("aac/he_mono.aac", *HE_CORE_MONO, partial(with_high_bands, channels=1), channels=1),
    Sample("aac/he_stereo.aac", *HE_CORE_STEREO, partial(with_high_bands, channels=2)),
    Sample("aac/he_v2.aac", *HE_CORE_FOR_STEREO, partial(with_high_bands, channels=1, has_stereo=True)),
    Sample("aac/program.aac", sound(22050), [*AAC, "-b:a", "48k", "-aac_pce", "1"]),
]

MP4 = [
    Sample("mp4/aac_stereo.m4a", sound(), [*AAC, "-b:a", "64k"]),
    Sample("mp4/aac_mono_8000.m4a", sound(8000, "mono", 0.5), [*AAC, "-b:a", "24k", "-movflags", "+faststart"]),
]


def he_in(suffix: str, adts: bytes) -> bytes:
    """HE-AAC whose container says nothing about the high bands."""
    with tempfile.TemporaryDirectory() as directory:
        path = Path(directory) / f"sound{suffix}"
        core, moved = Path(directory) / "sound.aac", ["-c", "copy", *BIT_EXACT, str(path)]
        core.write_bytes(with_high_bands(adts, channels=1, has_stereo=True))
        run(["ffmpeg", "-v", "error", "-i", str(core), *moved])
        return path.read_bytes()


MP4 += [Sample("mp4/he_v2.m4a", *HE_CORE_FOR_STEREO, partial(he_in, ".m4a"))]
ALAC = ["-c:a", "alac"]
FLAC_IN_MP4 = ["-c:a", "flac", *FLAC_16, "-frame_size", "512"]
MP4_LOSSLESS = [
    Sample("m4a/alac_s16_stereo.m4a", sound(), [*ALAC, "-sample_fmt", "s16p"]),
    Sample("m4a/alac_s24_surround.m4a", sound(48000, "5.1", 0.05), [*ALAC, "-sample_fmt", "s32p"]),
    Sample("m4a/alac_coarse.m4a", coarse_sound(), [*ALAC, "-sample_fmt", "s16p"]),
    Sample("m4a/flac.mp4", sound(16000), FLAC_IN_MP4),
    Sample(
        "m4a/flac_fragments.mp4", sound(16000), [*FLAC_IN_MP4, "-movflags", "+empty_moov", "-frag_duration", "60000"]
    ),
    Sample("caf/pcm_s16le.caf", sound(16000), ["-c:a", "pcm_s16le"]),
    Sample("caf/pcm_f32be.caf", sound(16000, "mono"), ["-c:a", "pcm_f32be"]),
    Sample("caf/pcm_mulaw.caf", sound(8000, "mono"), ["-c:a", "pcm_mulaw"]),
    Sample("caf/alac_s16_stereo.caf", sound(), [*ALAC, "-sample_fmt", "s16p"]),
    Sample("caf/alac_s24_surround.caf", sound(48000, "5.1", 0.05), [*ALAC, "-sample_fmt", "s32p"]),
    Sample("m4a/pcm_s16be.mov", sound(16000), ["-c:a", "pcm_s16be"]),
    Sample("m4a/pcm_s24le.mov", sound(16000), ["-c:a", "pcm_s24le"]),
    Sample("m4a/pcm_f32be.mov", sound(16000, "mono"), ["-c:a", "pcm_f32be"]),
]

VORBIS = ["-c:a", "libvorbis"]
SHORT_PAGES = ["-page_duration", "20000"]
OGG = [
    Sample("vorbis/q5_stereo.ogg", sound(), [*VORBIS, "-q:a", "5", *SHORT_PAGES]),
    Sample("vorbis/q0_mono_8000.ogg", sound(8000, "mono"), [*VORBIS, "-q:a", "0", *SHORT_PAGES]),
    Sample("vorbis/q3_surround.ogg", sound(48000, "5.1", 0.1), [*VORBIS, "-q:a", "3", *SHORT_PAGES]),
    Sample("vorbis/q3_mono.ogg", sound(22050, "mono"), [*VORBIS, "-q:a", "3", *SHORT_PAGES]),
    Sample("chain/q3_mono.ogg", sound(22050, "mono"), [*VORBIS, "-q:a", "3", *SHORT_PAGES], played_twice),
    Sample("oggflac/s16_stereo.oga", sound(16000), [*FLAC_SHORT, *SHORT_PAGES]),
    Sample("oggflac/s24_mono.oga", sound(16000, "mono"), FLAC_24),
]

SPEECH = ["-c:a", "libopus", "-application", "voip"]
MUSIC = ["-c:a", "libopus"]
OPUS = [
    Sample("opus/narrow_mono.opus", low_sound(8000, "mono"), [*SPEECH, "-b:a", "10k", *SHORT_PAGES]),
    Sample(
        "opus/narrow_10ms.opus",
        low_sound(8000, "mono"),
        [*SPEECH, "-b:a", "14k", "-frame_duration", "10", *SHORT_PAGES],
    ),
    Sample(
        "opus/medium_60ms.opus",
        low_sound(12000, "stereo"),
        [*SPEECH, "-b:a", "20k", "-frame_duration", "60", *SHORT_PAGES],
    ),
    Sample("opus/wide_stereo.opus", low_sound(16000, "stereo"), [*SPEECH, "-b:a", "20k", *SHORT_PAGES]),
    Sample(
        "opus/wide_redundant.opus",
        low_sound(16000, "mono"),
        [*SPEECH, "-b:a", "20k", "-fec", "1", "-packet_loss", "20", *SHORT_PAGES],
    ),
    Sample(
        "opus/four_streams.opus",
        low_sound(16000, "quad"),
        [*SPEECH, "-b:a", "64k", "-mapping_family", "255", *SHORT_PAGES],
    ),
    Sample("opus/wide_stereo.webm", low_sound(16000, "stereo"), [*SPEECH, "-b:a", "20k"]),
    Sample("opus/music_stereo.opus", sound(48000, "stereo"), [*MUSIC, "-b:a", "96k", *SHORT_PAGES]),
    Sample("opus/music_mono.opus", sound(48000, "mono"), [*MUSIC, "-b:a", "32k", *SHORT_PAGES]),
    Sample(
        "opus/music_2_5ms.opus",
        sound(48000, "stereo"),
        [*MUSIC, "-b:a", "128k", "-frame_duration", "2.5", *SHORT_PAGES],
    ),
    Sample("opus/music_surround.opus", sound(48000, "5.1"), [*MUSIC, "-b:a", "256k", *SHORT_PAGES]),
    Sample("opus/hybrid_stereo.opus", sound(48000, "stereo"), [*SPEECH, "-b:a", "32k", *SHORT_PAGES]),
    Sample(
        "opus/hybrid_10ms.opus",
        sound(24000, "mono"),
        [*SPEECH, "-b:a", "24k", "-frame_duration", "10", *SHORT_PAGES],
    ),
    Sample("opus/music.webm", sound(48000, "stereo"), [*MUSIC, "-b:a", "64k"]),
    Sample("opus/wide_mono.caf", low_sound(16000, "mono"), [*SPEECH, "-b:a", "16k"]),
]
"""The encoder chooses linear prediction for low sample and bit rates, the transform for music, and both for speech with a high sample rate."""

SPEEX = ["-c:a", "libspeex", *SHORT_PAGES]
SPEEX_SAMPLES = [
    *(
        Sample(f"speex/narrow_q{quality}.spx", low_sound(8000, "mono"), [*SPEEX, "-cbr_quality", str(quality)])
        for quality in (0, 1, 2, 3, 5, 7, 9, 10)
    ),
    *(
        Sample(f"speex/wide_q{quality}.spx", low_sound(16000, "mono"), [*SPEEX, "-cbr_quality", str(quality)])
        for quality in (0, 5, 7, 9, 10)
    ),
    *(
        Sample(f"speex/ultra_q{quality}.spx", low_sound(32000, "mono"), [*SPEEX, "-cbr_quality", str(quality)])
        for quality in (0, 6, 10)
    ),
    Sample("speex/narrow_stereo.spx", low_sound(8000, "stereo"), SPEEX),
    Sample("speex/ultra_stereo.spx", low_sound(32000, "stereo"), SPEEX),
    Sample("speex/three_frames.spx", low_sound(16000, "mono", 0.43), [*SPEEX, "-frames_per_packet", "3"]),
    *(
        Sample(f"speex/pauses_{rate}.spx", sound_with_pauses(rate), [*SPEEX, "-vad", "1", "-dtx", "1"])
        for rate in (8000, 16000, 32000)
    ),
    Sample("speex/variable.spx", sound_with_pauses(16000), [*SPEEX, "-q:a", "6", "-vad", "1"]),
    Sample("speex/more_headers.spx", low_sound(8000, "mono"), SPEEX, with_more_headers, codec_after_change="speex"),
    Sample(
        "speex/long_pages.spx",
        low_sound(8000, "mono", 2),
        ["-c:a", "libspeex", "-page_duration", "500000", "-metadata", "title=a title"],
    ),
    Sample("flv_lossy/speex.flv", low_sound(16000, "mono"), ["-c:a", "libspeex"]),
]
"""Every quality uses other modes of the bands: the narrow one has eight, that above it four, and the highest one of its own."""

MS_ADPCM = ["-c:a", "adpcm_ms", "-block_size", "256"]
IMA_ADPCM = ["-c:a", "adpcm_ima_wav", "-block_size", "256"]
ADX = ["-c:a", "adpcm_adx"]
ADPCM = [
    Sample("adpcm/ms_mono.wav", sound(8000, "mono"), MS_ADPCM),
    Sample("adpcm/ms_stereo.wav", sound(16000), MS_ADPCM),
    Sample("adpcm/ms_stereo.mov", sound(16000), [*MS_ADPCM, "-movie_timescale", "16000"]),
    Sample("adpcm/quicktime_mono.aifc", sound(8000, "mono"), ["-c:a", "adpcm_ima_qt", "-f", "aiff"]),
    Sample("adpcm/quicktime_stereo.caf", sound(16000), ["-c:a", "adpcm_ima_qt"]),
    Sample("adpcm/quicktime_stereo.mov", sound(16000), ["-c:a", "adpcm_ima_qt"]),
    Sample("adpcm/adx_stereo.adx", sound(), ADX),
    Sample("adpcm/adx_mono.adx", sound(16000, "mono"), ADX),
    Sample("adpcm/adx_cut_short.adx", sound(16000), ADX, lambda data: data[: len(data) // 2], problems=1),
    Sample("adpcm/g722.wav", sound(16000, "mono"), ["-c:a", "g722"]),
    Sample("adpcm/dfpwm.wav", sound(16000, "mono"), ["-c:a", "dfpwm"]),
    *(
        Sample(f"adpcm/g726_{rate}k.wav", sound(8000, "mono"), ["-c:a", "g726", "-b:a", f"{rate}k"])
        for rate in (16, 24, 32, 40)
    ),
    Sample("adpcm_ima/mono.wav", sound(8000, "mono"), IMA_ADPCM),
    Sample("adpcm_ima/stereo.wav", sound(16000), IMA_ADPCM),
]

MATROSKA = [
    Sample("flv/pcm.flv", sound(11025, seconds=0.5), ["-c:a", "pcm_s16le"]),
    Sample("flv/pcm_u8.flv", sound(22050, "mono", 0.3), ["-c:a", "pcm_u8"]),
    Sample("wav_frames/mp2.wav", sound(48000), ["-c:a", "mp2", "-b:a", "192k"]),
    Sample("wav_frames/ac3.wav", sound(48000, "mono", 0.256), ["-c:a", "ac3", "-b:a", "448k"]),
    Sample("mpegts/aac.ts", sound(48000), [*AAC, "-b:a", "64k"]),
    Sample("mpegts/mp3.ts", sound(32000, "mono"), [*LAME, "-b:a", "40k"]),
    Sample("mpegts/ac3.m2ts", sound(48000, "mono"), ["-c:a", "ac3", "-b:a", "448k", "-mpegts_m2ts_mode", "1"]),
    Sample("flv_lossy/mp3.flv", sound(22050, "mono", 0.5), [*LAME, "-b:a", "32k"]),
    Sample("flv_lossy/aac.flv", sound(48000), [*AAC, "-b:a", "64k"]),
    Sample("matroska/pcm_s24be.mka", sound(16000), ["-c:a", "pcm_s24be"]),
    Sample("matroska/flac.mka", sound(16000), ["-c:a", "flac", *FLAC_16, "-frame_size", "512"]),
    Sample("matroska/flac_live.mka", sound(16000), ["-c:a", "flac", *FLAC_16, "-frame_size", "512", "-live", "1"]),
    Sample("matroska/alac.mka", sound(), [*ALAC, "-sample_fmt", "s16p"]),
    Sample("matroska/adpcm_ms.mka", sound(16000, "mono"), MS_ADPCM),
    Sample("webm/vorbis.webm", sound(), [*VORBIS, "-q:a", "3"]),
    Sample("webm/mp3.mka", sound(32000, "mono"), [*LAME, "-b:a", "40k"]),
    Sample("webm/aac.mka", sound(), [*AAC, "-b:a", "64k"]),
    Sample("webm/he_v2.mka", *HE_CORE_FOR_STEREO, partial(he_in, ".mka")),
]
"""The last ones with lossy sound."""

WAVPACK = ["-c:a", "wavpack", "-sample_fmt"]
WAVPACK_SAMPLES = [
    Sample("wavpack/stereo.wv", sound(), [*WAVPACK, "s16p", "-frame_size", "1024"]),
    Sample("wavpack/surround.wv", sound(37800, "5.1", 0.02), [*WAVPACK, "s32p"]),
    Sample("wavpack/mono_u8.wv", sound(8000, "mono"), [*WAVPACK, "u8p", "-frame_size", "512"]),
    Sample("wavpack/float.wv", sound(16000), [*WAVPACK, "fltp", "-frame_size", "1024", "-compression_level", "3"]),
    Sample("wavpack/coarse.wv", coarse_sound(), [*WAVPACK, "s16p"]),
    Sample("wavpack/hybrid.wv", sound(), [*WAVPACK, "s16p"], lambda _: hybrid(2, 16, [18, -1, 2, -3], 3.0)),
    Sample("wavpack/hybrid_12_bits.wv", sound(), [*WAVPACK, "s16p"], lambda _: hybrid(1, 12, [17, 3], 2.5)),
]
"""The last two are not made by ffmpeg, which writes no rounded sound."""


def monkeys(version: int, level: int, frame_samples: int = 1 << 20) -> Callable[[bytes], bytes]:
    return partial(monkeys_audio.from_wav, version=version, level=level, frame_samples=frame_samples)


IN_WAV_16, IN_WAV_24 = ["-f", "wav", "-c:a", "pcm_s16le"], ["-f", "wav", "-c:a", "pcm_s24le"]
MONKEYS_AUDIO = [
    Sample("ape/stereo.ape", sound(), IN_WAV_16, monkeys(3990, 2000, 1024)),
    Sample("ape/mono_u8.ape", sound(8000, "mono"), ["-f", "wav", "-c:a", "pcm_u8"], monkeys(3990, 1000, 500)),
    Sample("ape/s24_insane.ape", sound(16000), IN_WAV_24, monkeys(3990, 5000, 1000)),
    Sample("ape/3_98.ape", sound(16000), IN_WAV_16, monkeys(3980, 3000, 1000)),
    Sample("ape/3_97.ape", sound(16000), IN_WAV_16, monkeys(3970, 4000)),
    Sample("ape/3_95_mono.ape", sound(16000, "mono"), IN_WAV_16, monkeys(3950, 2000)),
    Sample("ape/3_94.ape", sound(16000), IN_WAV_16, monkeys(3940, 3000)),
    Sample("ape/3_93_mono.ape", sound(16000, "mono"), IN_WAV_16, monkeys(3930, 4000)),
]
"""`ape/vendor_*.ape` are not made here: they are files of the reference encoder from the tests of oxideav-ape, see `LICENSE_THIRD_PARTY`."""

UNSUPPORTED = [
    Sample("unsupported/mono.tta", sound(8000, "mono", 2.5), ["-c:a", "tta"]),
    Sample("unsupported/adpcm_yamaha.wav", sound(8000, "mono"), ["-c:a", "adpcm_yamaha"]),
    Sample(
        "unsupported/speech.wma",
        sound(8000, "mono", 4),
        ["-c:a", "wmav2", "-b:a", "32k", "-metadata", "title=a title", "-metadata", "track=3/12"],
    ),
    Sample("unsupported/version_7.mpc", sound(8000), IN_WAV_16, lambda _: musepack.version_7(20, 100)),
    Sample("unsupported/version_8.mpc", sound(8000), IN_WAV_16, lambda _: musepack.version_8(50_000, 700)),
]


def tones(rate: int, layout: str, seconds: float) -> list[str]:
    """Like `sound` without the noise."""
    options, graph = sound(rate, layout, seconds)[:-1], sound(rate, layout, seconds)[-1]
    return [*options, re.sub(r"\+0\.2\*random\(\d\)-0\.1", "", graph)]


AC3_IN_MP4 = ["-c:a", "ac3", "-b:a", "384k", "-movie_timescale", "44100"]
AC3 = [
    Sample("ac3/stereo.ac3", sound(), ["-c:a", "ac3", "-b:a", "448k"]),
    Sample("ac3/surround.ac3", tones(48000, "5.1", 0.15), ["-c:a", "ac3", "-b:a", "640k"]),
    Sample("ac3/mono.eac3", sound(32000, "mono"), ["-c:a", "eac3", "-b:a", "192k"]),
    Sample("ac3/surround.eac3", tones(48000, "5.1", 0.15), ["-c:a", "eac3", "-b:a", "960k"]),
    Sample("ac3/stereo.m4a", sound(), AC3_IN_MP4),
    Sample("ac3/surround.mka", tones(48000, "5.1", 0.15), ["-c:a", "eac3", "-b:a", "960k"]),
]
"""With so many bits that there are hardly any lines without a value, for which every decoder makes its own noise."""

SBC = ["-c:a", "sbc", "-b:a"]
BLUETOOTH_AND_FLASH = [
    Sample("sbc/stereo.sbc", sound(), [*SBC, "328k"]),
    Sample("sbc/mono.sbc", sound(16000, "mono"), [*SBC, "64k"]),
    Sample("sbc/four_bands.sbc", sound(48000), [*SBC, "256k", "-sbc_delay", "0.003"]),
    Sample("nellymoser/8000.flv", sound(8000, "mono", 1), ["-c:a", "nellymoser"]),
    Sample("nellymoser/22050.flv", sound(22050, "mono", 0.5), ["-c:a", "nellymoser"]),
]

SAMPLES = (
    WAV
    + AIFF
    + FLAC
    + MPEG
    + AAC_SAMPLES
    + AC3
    + MP4
    + MP4_LOSSLESS
    + OGG
    + OPUS
    + SPEEX_SAMPLES
    + ADPCM
    + MATROSKA
    + WAVPACK_SAMPLES
    + BLUETOOTH_AND_FLASH
    + MONKEYS_AUDIO
    + UNSUPPORTED
)

NATIVE_FORMATS = {
    "pcm_u8": ("s8", "pcm_s8"),
    "pcm_s8": ("s8", "pcm_s8"),
    "pcm_s16be": ("s16", "pcm_s16le"),
    "pcm_s24be": ("s24", "pcm_s24le"),
    "pcm_s32be": ("s32", "pcm_s32le"),
    "pcm_f32be": ("f32", "pcm_f32le"),
    "pcm_f64be": ("f64", "pcm_f64le"),
    "pcm_s16le": ("s16", "pcm_s16le"),
    "pcm_s24le": ("s24", "pcm_s24le"),
    "pcm_s32le": ("s32", "pcm_s32le"),
    "pcm_f32le": ("f32", "pcm_f32le"),
    "pcm_f64le": ("f64", "pcm_f64le"),
    "pcm_alaw": ("s16", "pcm_s16le"),
    "pcm_mulaw": ("s16", "pcm_s16le"),
    "adpcm_ms": ("s16", "pcm_s16le"),
    "adpcm_ima_qt": ("s16", "pcm_s16le"),
    "adpcm_adx": ("s16", "pcm_s16le"),
    "adpcm_g722": ("s16", "pcm_s16le"),
    "dfpwm": ("s8", "pcm_s8"),
}
"""Name of the native samples in the library and the codec with which ffmpeg writes the same bytes, for each codec."""

LOSSLESS = {"flac", "alac", "ape"}
"""Codecs with integers of any number of bits."""

LOSSY = {
    "mp1": "mp1float",
    "mp2": "mp2float",
    "mp3": "mp3float",
    "vorbis": "vorbis",
    "opus": "libopus",
    "aac": "aac",
    "ac3": "ac3",
    "eac3": "eac3",
    "adpcm_ima_wav": "adpcm_ima_wav",
    "sbc": "sbc",
    "nellymoser": "nellymoser",
    "speex": "libspeex",
}
"""Codecs whose sound is only nearly the same, with the most exact decoder of ffmpeg."""

BYTES_PER_SAMPLE = {"pcm_s8": 1, "pcm_s16le": 2, "pcm_s24le": 3, "pcm_s32le": 4, "pcm_f32le": 4, "pcm_f64le": 8}


def run(command: list[str]) -> bytes:
    result = subprocess.run(command, capture_output=True)
    if result.returncode != 0:
        message = f"{' '.join(command)}\n{result.stderr.decode()}"
        raise RuntimeError(message)
    return result.stdout


def describe_lossy(path: Path, decoder: str, channels: int, trim: str | None) -> dict[str, object]:
    read = ["ffmpeg", "-v", "error", "-y", "-c:a", decoder, "-i", str(path)]
    if trim:
        read += ["-af", f"atrim={trim}"]
    run([*read, *FLAC_16, *BIT_EXACT, str(path.with_name(f"{path.name}{EXPECTED_SOUND}"))])
    # ffmpeg rounds the steps of IMA ADPCM in another way than the recommendation does.
    name = "s16" if decoder == "adpcm_ima_wav" else "f32"
    return {"format": name, "samples": len(run([*read, "-f", "f32le", "-"])) // (4 * channels)}


def describe_g726(wav: bytes) -> dict[str, object]:
    (bits,) = struct.unpack_from("<H", wav, wav.index(b"fmt ") + 22)
    samples = g726.decode(wav[data_position(wav) :], bits)
    decoded = struct.pack(f"<{len(samples)}h", *samples)
    return {"format": "s16", "samples": len(samples), "md5": hashlib.md5(decoded).hexdigest()}


def describe_wavpack(path: Path, stream: dict[str, str]) -> dict[str, object]:
    """ffmpeg does not tell how many of the lowest bits are always zero, the library leaves them out."""
    (flags,) = struct.unpack_from("<I", path.read_bytes(), 24)
    zeros, bits, is_float = flags >> 13 & 31, int(stream["bits_per_raw_sample"]), stream["sample_fmt"] == "fltp"
    raw_codec = "pcm_f32le" if is_float else {8: "pcm_s8"}.get(bits, f"pcm_s{bits}le")
    raw_format = raw_codec.removeprefix("pcm_")
    decoded = run(["ffmpeg", "-v", "error", "-i", str(path), "-f", raw_format, "-c:a", raw_codec, "-"])
    count = len(decoded) // BYTES_PER_SAMPLE[raw_codec]
    if zeros:
        decoded = struct.pack(f"<{count}h", *(sample >> zeros for sample in struct.unpack(f"<{count}h", decoded)))
    name = "f32" if is_float else f"s{bits - zeros}"
    return {"format": name, "samples": count // int(stream["channels"]), "md5": hashlib.md5(decoded).hexdigest()}


def describe(path: Path) -> dict[str, object]:
    fields = "stream=codec_name,sample_fmt,sample_rate,channels,bits_per_raw_sample,duration_ts,start_pts,initial_padding:format=format_name"
    probe = json.loads(run(["ffprobe", "-v", "error", "-show_entries", fields, "-of", "json", str(path)]))
    stream = probe["streams"][0]
    names = probe["format"]["format_name"].split(",")
    description = {
        # MP4 and its relatives share a list of names.
        "container": next((name for name in ("mp4", "matroska") if name in names), ",".join(names)),
        "codec": stream["codec_name"],
        "sample_rate": int(stream["sample_rate"]),
        "channels": stream["channels"],
    }
    if stream["codec_name"] == "adpcm_g726":
        return description | describe_g726(path.read_bytes())
    if stream["codec_name"] in LOSSY:
        # ffmpeg plays the padding of the encoder at the end of MP4 and of blocks of ADPCM.
        trim = f"end_sample={stream['duration_ts']}" if path.suffix in {".m4a", ".wav"} else None
        if path.suffix == ".mka" and stream.get("initial_padding"):
            # In Matroska it plays the delay of the encoder as well.
            trim = f"start_sample={stream['initial_padding']}"
        if path.suffix == ".spx":
            # The same for Speex in Ogg, where the first position tells the delay. The last packet may have fewer frames than the last position tells.
            delay = -stream["start_pts"]
            trim = f"start_sample={delay},apad=whole_len={stream['duration_ts'] - delay}"
        return description | describe_lossy(path, LOSSY[stream["codec_name"]], stream["channels"], trim)
    if stream["codec_name"] == "wavpack":
        return description | describe_wavpack(path, stream)
    if stream["codec_name"] in LOSSLESS:
        bits = int(stream["bits_per_raw_sample"])
        name = f"s{bits}"
        raw_codec = "pcm_s8" if bits == 8 else f"pcm_s{(bits + 7) // 8 * 8}le"
    elif stream["codec_name"] in NATIVE_FORMATS:
        name, raw_codec = NATIVE_FORMATS[stream["codec_name"]]
    else:
        return description
    raw_format = raw_codec.removeprefix("pcm_")
    is_padded = stream["codec_name"] in {"adpcm_ms", "adpcm_ima_qt"} and "duration_ts" in stream
    trim = ["-af", f"atrim=end_sample={stream['duration_ts']}"] if is_padded else []
    decoded = run(["ffmpeg", "-v", "error", "-i", str(path), *trim, "-f", raw_format, "-c:a", raw_codec, "-"])
    return description | {
        "format": name,
        "samples": len(decoded) // (BYTES_PER_SAMPLE[raw_codec] * stream["channels"]),
        "md5": hashlib.md5(decoded).hexdigest(),
    }


def make(sample: Sample) -> str:
    path = CORPUS / sample.path
    path.parent.mkdir(parents=True, exist_ok=True)
    run(["ffmpeg", "-v", "error", "-y", *sample.source, *sample.options, *BIT_EXACT, str(path)])
    expected = describe(path) | {"codec": sample.codec_after_change} if sample.codec_after_change else None
    if sample.change:
        path.write_bytes(sample.change(path.read_bytes()))
    sound_path = path.with_name(f"{path.name}{EXPECTED_SOUND}")
    expected = (expected or describe(path)) | {"problems": sample.problems}
    if sample.channels:
        expected["channels"] = sample.channels
        run(
            [
                "ffmpeg",
                "-v",
                "error",
                "-y",
                "-i",
                str(path),
                "-af",
                "pan=mono|c0=c0",
                *FLAC_16,
                *BIT_EXACT,
                str(sound_path),
            ]
        )
    path.with_name(f"{path.name}.json").write_text(json.dumps(expected, indent=2) + "\n")
    if sample.change is played_twice:
        # ffmpeg does not play both streams as one, so its sound is not what is expected.
        sound_path.unlink(missing_ok=True)
    return f"{sample.path}: {path.stat().st_size} bytes"


def main() -> None:
    filters = sys.argv[1:]
    chosen = [sample for sample in SAMPLES if not filters or any(part in sample.path for part in filters)]
    with ThreadPoolExecutor() as pool:
        for line in pool.map(make, chosen):
            print(line)


if __name__ == "__main__":
    main()
