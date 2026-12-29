"""Films and sounds as the muxers of GStreamer write them, finished ones and recordings that ended badly.

Usage: python3 scripts/gstreamer_files.py <directory> [--group finished|variants|broken] [--only REGEX] [--jobs N]

Writes a file for every pair of a muxer and a codec that go together and prints which pipelines failed. Needs `gst-launch-1.0` in the
PATH (packages of conda-forge work without root: gstreamer, gst-plugins-base, -good, -bad, -ugly, gst-libav; isofmp4mux, cmafmux and
eflvmux are in gst-plugins-rs) and `ffmpeg` for streams that these packages have no encoder for. `scripts/compare_files.py` compares what
vidia and audia read there with ffmpeg.
"""

import argparse
import os
import re
import shlex
import signal
import subprocess
import sys
import threading
import time
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace
from enum import StrEnum
from pathlib import Path

PICTURES = 60
RATE = 25
SOUND_BUFFERS = 120
SAMPLES_IN_BUFFER = 960
TIMEOUT_SECONDS = 60
SECONDS_BEFORE_END = 4.0
DISK_BYTES = 40_000


class End(StrEnum):
    """How a recording ends."""

    FINISHED = "finished"
    KILLED = "killed"
    """SIGKILL, as by a crash or a lack of memory."""
    INTERRUPTED = "interrupted"
    """The pipeline is stopped without an end of the stream."""
    FAILED = "failed"
    """An element of the pipeline reports an error."""
    DISK_FULL = "diskfull"


@dataclass(frozen=True, slots=True)
class Codec:
    name: str
    """What stands between the source and the muxer; `{raw}` becomes the caps in front of the encoder."""
    encode: str
    """Format of raw pictures, or empty when the encoder may choose."""
    raw: str = ""
    """Encoder of ffmpeg and the container for `filesrc`, for what these packages cannot encode."""
    by_ffmpeg: str = ""


VIDEOS = {
    codec.name: codec
    for codec in (
        Codec("vp8", "vp8enc deadline=1 keyframe-max-dist=25"),
        Codec("vp9", "vp9enc deadline=1 cpu-used=8 keyframe-max-dist=25 ! vp9parse"),
        Codec("vp9_10", "vp9enc deadline=1 cpu-used=8 keyframe-max-dist=25 ! vp9parse", "I420_10LE"),
        Codec("vp9_444", "vp9enc deadline=1 cpu-used=8 keyframe-max-dist=25 ! vp9parse", "Y444"),
        Codec("av1", "ivfparse ! av1parse", by_ffmpeg="libsvtav1 -preset 10 -g 25|ivf"),
        Codec("av1_10", "ivfparse ! av1parse", by_ffmpeg="libsvtav1 -preset 10 -g 25 -pix_fmt yuv420p10le|ivf"),
        Codec("h264", "x264enc speed-preset=ultrafast key-int-max=25 bframes=0 ! h264parse", "I420"),
        Codec("h264b", "x264enc speed-preset=medium key-int-max=25 bframes=3 b-pyramid=true ! h264parse", "I420"),
        Codec("h264_10", "x264enc speed-preset=veryfast key-int-max=25 ! h264parse", "I420_10LE"),
        Codec("h264_il", "x264enc speed-preset=veryfast key-int-max=25 interlaced=true ! h264parse", "I420"),
        Codec(
            "h265", "qtdemux ! h265parse", by_ffmpeg="libx265 -preset ultrafast -g 25 -x265-params log-level=none|mp4"
        ),
        Codec(
            "h265b",
            "qtdemux ! h265parse",
            by_ffmpeg="libx265 -preset fast -g 25 -x265-params log-level=none:bframes=4|mp4",
        ),
        Codec("mpeg4", "avenc_mpeg4 gop-size=25 ! mpeg4videoparse"),
        Codec("mpeg4b", "avenc_mpeg4 gop-size=25 max-bframes=2 ! mpeg4videoparse"),
        Codec("mpeg2", "avenc_mpeg2video gop-size=12 ! mpegvideoparse"),
        Codec("mpeg2b", "avenc_mpeg2video gop-size=12 max-bframes=2 ! mpegvideoparse"),
        Codec("mpeg1", "avenc_mpeg1video gop-size=12 ! mpegvideoparse"),
        Codec("theora", "oggdemux", by_ffmpeg="libtheora -g 25|ogg"),
        Codec("mjpeg", "jpegenc"),
        Codec("mjpeg_av", "avenc_mjpeg"),
        Codec("prores", "avenc_prores_ks", "I422_10LE"),
        Codec("ffv1", "avenc_ffv1"),
        Codec("dv", "avidemux", by_ffmpeg="dvvideo -pix_fmt yuv420p|avi"),
        Codec("dnxhd", "avenc_dnxhd bitrate=36000000", "Y42B"),
        Codec("h263", "avenc_h263 ! h263parse"),
        Codec("h263p", "avenc_h263p ! h263parse"),
        Codec("flv1", "avenc_flv"),
        Codec("wmv1", "avenc_wmv1"),
        Codec("wmv2", "avenc_wmv2"),
        Codec("msmpeg4v3", "avenc_msmpeg4"),
        Codec("huffyuv", "avenc_huffyuv"),
        Codec("raw_i420", "identity", "I420"),
        Codec("raw_yuy2", "identity", "YUY2"),
        Codec("raw_uyvy", "identity", "UYVY"),
        Codec("raw_rgb", "identity", "RGB"),
        Codec("raw_bgr", "identity", "BGR"),
        Codec("raw_v210", "identity", "v210"),
        Codec("raw_gray", "identity", "GRAY8"),
    )
}

SOUNDS = {
    codec.name: codec
    for codec in (
        Codec("opus", "opusenc ! opusparse"),
        Codec("vorbis", "vorbisenc ! vorbisparse"),
        Codec("aac", "avenc_aac ! aacparse"),
        Codec("mp3", "lamemp3enc ! mpegaudioparse"),
        Codec("mp2", "avenc_mp2 ! mpegaudioparse", "S16LE"),
        Codec("flac", "flacenc ! flacparse"),
        Codec("flac24", "flacenc ! flacparse", "S24LE"),
        Codec("ac3", "avenc_ac3 ! ac3parse"),
        Codec("eac3", "avenc_eac3 ! ac3parse"),
        Codec("dts", "dcaparse", by_ffmpeg="dca -strict -2 -ac 2|dts"),
        Codec("alac", "avenc_alac"),
        Codec("adpcm_swf", "avenc_adpcm_swf", "S16LE"),
        Codec("adpcm_ima", "adpcmenc layout=dvi", "S16LE"),
        Codec("alaw", "alawenc", "S16LE"),
        Codec("mulaw", "mulawenc", "S16LE"),
        Codec("tta", "avenc_tta"),
        Codec("wma1", "avenc_wmav1"),
        Codec("wma2", "avenc_wmav2"),
        Codec("u8", "identity", "U8"),
        Codec("s8", "identity", "S8"),
        Codec("s16le", "identity", "S16LE"),
        Codec("s16be", "identity", "S16BE"),
        Codec("s24le", "identity", "S24LE"),
        Codec("s24be", "identity", "S24BE"),
        Codec("s32le", "identity", "S32LE"),
        Codec("s32be", "identity", "S32BE"),
        Codec("f32le", "identity", "F32LE"),
        Codec("f64le", "identity", "F64LE"),
    )
}


@dataclass(frozen=True, slots=True)
class Muxer:
    name: str
    element: str
    extension: str
    videos: str
    sounds: str
    """Sound for the files that are about the video, and the video for those about sound."""
    usual_sound: str = ""
    usual_video: str = ""
    """Rate of the sound where the muxer does not take the usual one."""
    hz: int = 0


ALL_PCM = "u8 s16le s16be s24le s24be s32le s32be f32le f64le"
MATROSKA_VIDEOS = "vp8 vp9 vp9_10 vp9_444 av1 av1_10 h264 h264b h264_10 h264_il h265 h265b mpeg4 mpeg4b mpeg2 mpeg2b mpeg1 theora mjpeg"
MATROSKA_VIDEOS += " mjpeg_av prores ffv1 dv h263 h263p wmv1 wmv2 msmpeg4v3 huffyuv raw_i420 raw_yuy2 raw_uyvy raw_rgb raw_bgr raw_gray"
MATROSKA_SOUNDS = "opus vorbis aac mp3 mp2 flac flac24 ac3 eac3 dts tta alaw mulaw adpcm_ima wma1 wma2 " + ALL_PCM
MP4_VIDEOS = "h264 h264b h264_10 h264_il h265 h265b av1 av1_10 vp9 vp9_10 mpeg4 mpeg4b"
MP4_SOUNDS = "aac mp3 opus ac3 eac3 alac"
MOV_VIDEOS = MP4_VIDEOS + " vp8 prores mjpeg mjpeg_av h263 h263p raw_rgb raw_uyvy raw_v210"
MOV_SOUNDS = "aac mp3 opus ac3 alac alaw mulaw adpcm_ima s8 u8 s16le s16be s24le s24be s32le s32be"
ISO_VIDEOS = "h264 h264b h265 h265b av1 av1_10 vp8 vp9 vp9_10 raw_i420 raw_uyvy raw_rgb"
ISO_SOUNDS = "aac opus flac flac24 ac3 eac3 s16le s16be s24le s24be s32le s32be f32le f64le"
AVI_VIDEOS = (
    "mjpeg mjpeg_av mpeg4 mpeg4b mpeg2 mpeg1 h264 h264b h263 h263p huffyuv wmv1 wmv2 msmpeg4v3 vp8 raw_i420 raw_yuy2"
)
AVI_VIDEOS += " raw_uyvy raw_bgr raw_v210 raw_gray"
AVI_SOUNDS = "aac mp3 mp2 ac3 alaw mulaw wma1 wma2 u8 s16le s24le s32le"
FLV_SOUNDS = "aac mp3 alaw mulaw adpcm_swf u8 s16le"
TS_VIDEOS = "h264 h264b h264_10 h264_il h265 h265b av1 mpeg4 mpeg2 mpeg2b mpeg1 vp9"
TS_SOUNDS = "aac mp3 mp2 ac3 dts opus"

MUXERS = {
    muxer.name: muxer
    for muxer in (
        Muxer("matroska", "matroskamux", "mkv", MATROSKA_VIDEOS, MATROSKA_SOUNDS, "opus", "vp8"),
        Muxer(
            "matroska_live", "matroskamux streamable=true", "mkv", "vp8 h264 h264b", "opus vorbis aac", "opus", "vp8"
        ),
        Muxer("webm", "webmmux", "webm", "vp8 vp9 vp9_10 vp9_444 av1", "opus vorbis", "opus", "vp8"),
        Muxer("webm_live", "webmmux streamable=true", "webm", "vp8 vp9 av1", "opus vorbis", "opus", "vp8"),
        Muxer("mp4", "mp4mux", "mp4", MP4_VIDEOS, MP4_SOUNDS, "aac", "h264"),
        Muxer("mp4_fast", "mp4mux faststart=true", "mp4", "h264 h264b h265b av1", "aac opus", "aac", "h264"),
        Muxer("mp4_frag", "mp4mux fragment-duration=500", "mp4", MP4_VIDEOS, MP4_SOUNDS, "aac", "h264"),
        Muxer(
            "mp4_fragfin",
            "mp4mux fragment-duration=500 fragment-mode=first-moov-then-finalise",
            "mp4",
            "h264 h264b h265b",
            "aac",
            "aac",
            "h264",
        ),
        Muxer(
            "mp4_reserved",
            "mp4mux reserved-max-duration=60000000000 reserved-moov-update-period=500000000",
            "mp4",
            "h264 h264b",
            "aac",
            "aac",
            "h264",
        ),
        Muxer("mov", "qtmux", "mov", MOV_VIDEOS, MOV_SOUNDS, "aac", "h264"),
        Muxer("3gp", "3gppmux", "3gp", "h264 h263 mpeg4", "aac mp3", "aac", "h264"),
        Muxer("ismv", "ismlmux fragment-duration=500", "ismv", "h264 mpeg4", "aac", "aac", "h264"),
        Muxer("fmp4", "isofmp4mux fragment-duration=1000000000", "mp4", ISO_VIDEOS, ISO_SOUNDS, "aac", "h264"),
        Muxer(
            "fmp4_mfra",
            "isofmp4mux fragment-duration=1000000000 write-mfra=true write-mehd=true",
            "mp4",
            "h264 h265b",
            "aac opus",
            "aac",
            "h264",
        ),
        Muxer("cmaf", "cmafmux fragment-duration=1000000000", "mp4", "h264 h264b h265b av1", "aac opus eac3 s16le"),
        Muxer("isomp4", "isomp4mux", "mp4", ISO_VIDEOS, ISO_SOUNDS, "aac", "h264"),
        Muxer("avi", "avimux", "avi", AVI_VIDEOS, AVI_SOUNDS, "mp3", "mjpeg"),
        Muxer("flv", "flvmux", "flv", "h264 h264b flv1", FLV_SOUNDS, "aac", "h264", 44_100),
        Muxer("flv_live", "flvmux streamable=true", "flv", "h264 h264b", "aac mp3", "aac", "h264", 44_100),
        Muxer("eflv", "eflvmux", "flv", "h264 h264b h265 h265b", FLV_SOUNDS, "aac", "h264", 44_100),
        Muxer("ts", "mpegtsmux enable-custom-mappings=true", "ts", TS_VIDEOS, TS_SOUNDS, "aac", "h264"),
        Muxer("m2ts", "mpegtsmux m2ts-mode=true", "m2ts", "h264b h265b mpeg2b", "aac ac3 mp2", "ac3", "h264"),
        Muxer("ts_cbr", "mpegtsmux bitrate=4000000 alignment=7", "ts", "h264b mpeg2b", "aac mp2", "mp2", "mpeg2"),
        Muxer("ps", "mpegpsmux", "mpg", "mpeg1 mpeg2 mpeg2b mpeg4 h264 h264b", "mp2 mp3 aac", "mp2", "mpeg2"),
        Muxer("ogg", "oggmux", "ogg", "theora vp8", "vorbis opus flac", "vorbis", "theora"),
        Muxer("ogg_skeleton", "oggmux skeleton=true", "ogg", "theora vp8", "vorbis opus", "vorbis", "theora"),
        Muxer("asf", "asfmux", "asf", "wmv1 wmv2", "wma1 wma2 mp3", "wma2", "wmv2"),
        Muxer(
            "mxf", "mxfmux", "mxf", "mpeg2 mpeg2b h264 dnxhd raw_uyvy raw_rgb", "s16le s24le alaw mp2", "s16le", "mpeg2"
        ),
        Muxer("wav", "wavenc", "wav", "", "u8 s16le s24le s32le f32le f64le alaw mulaw"),
        Muxer("aiff", "aiffmux", "aiff", "", "s8 s16be s24be s32be"),
        Muxer("bare_flac", "identity", "flac", "", "flac flac24"),
        Muxer("bare_mp3", "xingmux", "mp3", "", "mp3"),
        Muxer("id3_mp3", "id3mux", "mp3", "", "mp3"),
        Muxer("bare_ac3", "identity", "ac3", "", "ac3 eac3"),
    )
}


@dataclass(frozen=True, slots=True)
class Job:
    name: str
    pipeline: str
    target: Path
    end: End = End.FINISHED
    """Seconds after which a recording is stopped."""
    after: float = SECONDS_BEFORE_END


@dataclass(frozen=True, slots=True)
class Scene:
    """What a source shows and sounds like."""

    size: tuple[int, int] = (320, 240)
    rate: str = f"{RATE}/1"
    pictures: int = PICTURES
    buffers: int = SOUND_BUFFERS
    hz: int = 48_000
    channels: int = 2
    is_live: bool = False
    """Elements between the source of pictures and the encoder."""
    filters: str = ""
    sound_filters: str = ""
    sound_late_ns: int = 0
    picture_late_ns: int = 0
    is_tagged: bool = False


def needed_scene(codec: str, scene: Scene) -> Scene:
    """Some codecs take only their own sizes and rates."""
    fixed = {"dv": ((720, 576), "25/1"), "dnxhd": ((1920, 1080), "25/1"), "h263": ((352, 288), "30000/1001")}
    size, rate = fixed.get(codec, (scene.size, scene.rate))
    return replace(scene, size=size, rate=rate)


def by_ffmpeg(codec: Codec, kind: str, scene: Scene, directory: Path) -> str:
    """Encodes a stream once with ffmpeg and returns the source that reads it."""
    if scene.pictures < 0:
        scene = replace(scene, pictures=1000, buffers=2000)
    encoder, _, container = codec.by_ffmpeg.partition("|")
    width, height = scene.size
    path = directory / "streams" / f"{codec.name}-{width}x{height}-{scene.pictures}.{container}"
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        seconds = scene.pictures / RATE if kind == "v" else scene.buffers * SAMPLES_IN_BUFFER / scene.hz
        source = f"testsrc2=s={width}x{height}:r={scene.rate}" if kind == "v" else f"sine=440:r={scene.hz}"
        part = path.with_suffix(f".{os.getpid()}-{threading.get_ident()}.part")
        command = ["ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i", source, "-t", str(seconds)]
        command += [f"-c:{kind}", *encoder.split(), "-f", container, str(part)]
        subprocess.run(command, check=True, capture_output=True, timeout=TIMEOUT_SECONDS)
        part.replace(path)
    return f"filesrc location={shlex.quote(str(path))}"


def tagged_sound(scene: Scene, directory: Path) -> Path:
    """Muxers write the tags that a demuxer or decoder tells; `taginject` escapes letters that are not ASCII."""
    path = directory / "streams" / f"tagged-{scene.hz}.flac"
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        part = path.with_suffix(f".{os.getpid()}-{threading.get_ident()}.part")
        command = ["ffmpeg", "-nostdin", "-y", "-v", "error", "-f", "lavfi", "-i", f"sine=440:r={scene.hz}", "-t", "3"]
        for key, value in TAGS.items():
            command += ["-metadata", f"{key}={value}"]
        subprocess.run([*command, "-f", "flac", str(part)], check=True, capture_output=True, timeout=TIMEOUT_SECONDS)
        part.replace(path)
    return path


def video_chain(codec: Codec, scene: Scene, directory: Path) -> str:
    scene = needed_scene(codec.name, scene)
    if codec.by_ffmpeg:
        return f"{by_ffmpeg(codec, 'v', scene, directory)} ! {codec.encode}"
    width, height = scene.size
    raw = f"video/x-raw,width={width},height={height},framerate={scene.rate}" + (
        f",format={codec.raw}" if codec.raw else ""
    )
    if codec.name == "h264_il":
        raw += ",interlace-mode=interleaved"
    live = " is-live=true" if scene.is_live else ""
    late = f" timestamp-offset={scene.picture_late_ns}" if scene.picture_late_ns else ""
    source = f"videotestsrc num-buffers={scene.pictures} pattern=ball{live}{late}"
    return f"{source} ! {raw} ! {scene.filters}videoconvert ! {codec.encode}"


def sound_chain(codec: Codec, scene: Scene, directory: Path) -> str:
    if codec.by_ffmpeg:
        return f"{by_ffmpeg(codec, 'a', scene, directory)} ! {codec.encode}"
    hz = 48_000 if codec.name == "opus" else scene.hz
    raw = f"audio/x-raw,rate={hz},channels={scene.channels}" + (f",format={codec.raw}" if codec.raw else "")
    live = " is-live=true" if scene.is_live else ""
    late = f" timestamp-offset={scene.sound_late_ns}" if scene.sound_late_ns else ""
    source = f"audiotestsrc num-buffers={scene.buffers} samplesperbuffer={SAMPLES_IN_BUFFER} wave=pink-noise volume=0.3{live}{late}"
    if scene.is_tagged:
        source = f"filesrc location={shlex.quote(str(tagged_sound(scene, directory)))} ! flacparse ! flacdec"
        raw = raw.partition(",channels")[0]
    # an identity would pass the caps on to the sink of wavenc
    return f"{source} ! audioconvert ! {raw} ! {scene.sound_filters}{codec.encode}"


def pipeline(muxer: Muxer, videos: list[str], sounds: list[str], scene: Scene, directory: Path, target: Path) -> str:
    # what a killed program had not handed over to the system yet would only be lost
    buffering = " buffer-mode=unbuffered" if scene.is_live else ""
    sink = f"filesink location={shlex.quote(str(target))}{buffering}"
    if muxer.hz:
        is_telephone = not {"alaw", "mulaw"}.isdisjoint(sounds)
        scene = replace(scene, hz=8000, channels=1) if is_telephone else replace(scene, hz=muxer.hz)
    chains = [video_chain(VIDEOS[name], scene, directory) for name in videos]
    chains += [sound_chain(SOUNDS[name], scene, directory) for name in sounds]
    if len(chains) == 1 and muxer.name in {"wav", "aiff", "bare_flac", "bare_mp3", "id3_mp3", "bare_ac3"}:
        return f"{chains[0]} ! {muxer.element} ! {sink}"
    queued = " ".join(f"{chain} ! queue max-size-time=0 max-size-bytes=0 ! mux." for chain in chains)
    return f"{muxer.element} name=mux ! {sink} {queued}"


def finished_jobs(directory: Path) -> list[Job]:
    """Every muxer with every codec: sound and video, only one of them."""
    jobs: list[Job] = []

    def add(muxer: Muxer, videos: list[str], sounds: list[str]) -> None:
        name = f"{muxer.name}-{'_'.join(videos) or 'none'}-{'_'.join(sounds) or 'none'}"
        target = directory / f"{name}.{muxer.extension}"
        jobs.append(Job(name, pipeline(muxer, videos, sounds, Scene(), directory, target), target))

    for muxer in MUXERS.values():
        for video in muxer.videos.split():
            add(muxer, [video], [])
            if muxer.usual_sound:
                add(muxer, [video], [muxer.usual_sound])
        for sound in muxer.sounds.split():
            add(muxer, [], [sound])
            if muxer.usual_video:
                add(muxer, [muxer.usual_video], [sound])
    return list({job.name: job for job in jobs}.values())


TAGS = {"title": "Zażółć gęślą jaźń", "artist": "Пример 例", "album": "Süß", "comment": 'ą, "b"', "track": "3"}
SCREEN = "identity drop-probability=0.8 ! "
VARIANTS: dict[str, Scene] = {
    "late_sound": Scene(sound_late_ns=700_000_000),
    "late_picture": Scene(picture_late_ns=700_000_000),
    "late_both": Scene(picture_late_ns=3_600_000_000_000, sound_late_ns=3_600_000_000_000),
    "screen": Scene(rate="30/1", pictures=150, buffers=250, filters=SCREEN),
    "still": Scene(rate="1/2", pictures=4, buffers=400),
    "odd": Scene(size=(174, 142)),
    "tiny": Scene(size=(18, 34)),
    "tags": Scene(is_tagged=True),
    "ntsc": Scene(rate="30000/1001"),
    "mono44": Scene(hz=44_100, channels=1),
    "surround": Scene(channels=6),
    "short_sound": Scene(buffers=30),
    "short_picture": Scene(pictures=12),
    "one_picture": Scene(pictures=1, buffers=3),
    "gap_sound": Scene(sound_filters="identity drop-probability=0.1 ! "),
}


STEREO_ONLY = {"mp2", "mp3", "wma1", "wma2"}
FIXED_RATES = {"mpeg1", "mpeg2"}


def usual_pairs(muxer: Muxer) -> tuple[str, str]:
    video = muxer.usual_video or next(iter(muxer.videos.split()), "")
    sound = muxer.usual_sound or next(iter(muxer.sounds.split()), "")
    return video, sound


def variant_jobs(directory: Path) -> list[Job]:
    jobs = []
    for muxer in MUXERS.values():
        video, sound = usual_pairs(muxer)
        both = [[video] if video else [], [sound] if sound else []]
        if muxer.name == "cmaf":
            both = [[video], []]
        pairs = [("", both)]
        if "h264b" in muxer.videos.split():
            pairs.append(("b", [["h264b"], both[1]]))
        for variant, scene in VARIANTS.items():
            if (variant == "surround" and sound in STEREO_ONLY) or (variant == "still" and video in FIXED_RATES):
                continue
            for suffix, (videos, sounds) in pairs:
                target = directory / f"{muxer.name}-{variant}{suffix}.{muxer.extension}"
                jobs.append(Job(target.stem, pipeline(muxer, videos, sounds, scene, directory, target), target))
        if muxer.usual_sound and muxer.name not in {"flv", "flv_live", "eflv"}:
            target = directory / f"{muxer.name}-two_sounds.{muxer.extension}"
            line = pipeline(muxer, [video], [sound, sound], Scene(), directory, target)
            jobs.append(Job(target.stem, line, target))
    return jobs


def broken_jobs(directory: Path) -> list[Job]:
    """Live recordings that end in every way but the right one, and one whose sound ended before."""
    jobs = []
    for muxer in MUXERS.values():
        video, sound = usual_pairs(muxer)
        choices = {video} | ({"vp9", "h264", "h264b"} & set(muxer.videos.split()))
        for codec in sorted(filter(None, choices)) or [""]:
            videos, sounds = (
                ([codec] if codec else []),
                ([sound] if sound and (muxer.name != "cmaf" or not codec) else []),
            )
            for end in (End.KILLED, End.INTERRUPTED, End.FAILED, End.DISK_FULL):
                failing = "identity error-after=70 ! " if end is End.FAILED else ""
                # a source without an end tells the muxer no length, as a camera does
                is_endless = end is End.KILLED
                scene = Scene(
                    is_live=True,
                    pictures=-1 if is_endless else 1000,
                    buffers=-1 if is_endless else 2000,
                    rate="30/1",
                    filters=failing if codec else "",
                    sound_filters="" if codec else failing,
                )
                target = directory / f"{muxer.name}-{codec or sound}-{end}.{muxer.extension}"
                jobs.append(Job(target.stem, pipeline(muxer, videos, sounds, scene, directory, target), target, end))
            if videos and sounds:
                scene = Scene(is_live=True, pictures=1000, buffers=40, rate="30/1")
                target = directory / f"{muxer.name}-{codec}-killed_after_sound.{muxer.extension}"
                line = pipeline(muxer, videos, sounds, scene, directory, target)
                jobs.append(Job(target.stem, line, target, End.KILLED))
    return jobs


def run(job: Job) -> str | None:
    """Returns why there is no file."""
    command = ["gst-launch-1.0", "-q", *shlex.split(job.pipeline)]
    if job.end is End.DISK_FULL:
        command = ["env", "--ignore-signal=XFSZ", "prlimit", f"--fsize={DISK_BYTES}", *command]
    process = subprocess.Popen(command, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    if job.end in {End.KILLED, End.INTERRUPTED}:
        time.sleep(job.after)
        process.send_signal(signal.SIGKILL if job.end is End.KILLED else signal.SIGINT)
    try:
        _, errors = process.communicate(timeout=TIMEOUT_SECONDS)
    except subprocess.TimeoutExpired:
        process.kill()
        process.communicate()
        return "timeout"
    is_written = job.target.exists() and job.target.stat().st_size > 0
    if job.end is End.FINISHED and process.returncode != 0:
        job.target.unlink(missing_ok=True)
        return next(
            (line for line in errors.splitlines() if "ERROR" in line or "WARNING" in line), errors[-200:]
        ).strip()
    return None if is_written else "nothing was written"


GROUPS: dict[str, Callable[[Path], list[Job]]] = {
    "finished": finished_jobs,
    "variants": variant_jobs,
    "broken": broken_jobs,
}


def write_all(jobs: list[Job], at_once: int) -> None:
    with ThreadPoolExecutor(at_once) as executor:
        results = list(executor.map(run, jobs))
    failures = [(job, reason) for job, reason in zip(jobs, results, strict=True) if reason]
    for job, reason in failures:
        print(f"{job.name}: {reason}")
    print(f"{len(jobs) - len(failures)} of {len(jobs)} files written", file=sys.stderr)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--group", choices=GROUPS, default="finished")
    parser.add_argument("--only", default="")
    parser.add_argument("--jobs", type=int, default=6)
    arguments = parser.parse_args()
    arguments.directory.mkdir(parents=True, exist_ok=True)
    jobs = [job for job in GROUPS[arguments.group](arguments.directory) if re.search(arguments.only, job.name)]
    write_all(jobs, arguments.jobs)


if __name__ == "__main__":
    main()
