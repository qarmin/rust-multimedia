"""The large corpus: every format that ffmpeg can write and the library is meant to read, with many settings.

It is generated into `tmp/corpus/`, one directory for each format, and never committed. A finished format gets all the settings in which its encoder behaves differently.
"""

import subprocess
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, field
from itertools import product
from pathlib import Path

from he_aac import with_high_bands
from programs import ROOT

CORPUS = ROOT / "tmp" / "corpus"
MASTERS = CORPUS / "masters"
CHANNELS = {"mono": 1, "stereo": 2, "2.1": 3, "quad": 4, "5.1": 6, "7.1": 8}
PART_SECONDS = 0.5
LAST_PART_SECONDS = 0.53

NARROW = (8000,)
COMMON = (44100, 48000)
HIGH = (8000, 44100, 192000)
MPEG_2_AND_2_5 = (8000, 11025, 12000, 16000, 22050, 24000)
MONO_STEREO = ("mono", "stereo")
SURROUND = ("mono", "stereo", "2.1", "quad", "5.1", "7.1")


@dataclass(frozen=True)
class Format:
    name: str
    suffix: str
    """Options of the encoder by the name of the setting."""
    settings: dict[str, list[str]]
    rates: tuple[int, ...] = COMMON
    layouts: tuple[str, ...] = MONO_STEREO
    is_lossy: bool = False
    """The decoder of ffmpeg is not the one to compare with."""
    is_opus: bool = False
    """Its own decoder of ffmpeg is not the one to compare with either."""
    is_speex: bool = False
    """Lines without a value are noise, which every decoder makes in its own way."""
    has_noise: bool = False
    """The decoder of ffmpeg makes integers of 16 bits."""
    is_clipped: bool = False
    """Lines without a value have a random sign, every decoder another one."""
    has_random_signs: bool = False
    """Options for ffmpeg in front of the output, the same for all settings."""
    options: list[str] = field(default_factory=list)
    """The settings make the core of HE-AAC, which gets its high frequencies afterwards."""
    has_high_bands: bool = False
    """Samples of the delay of the encoder that ffmpeg plays although the file tells it."""
    played_delay: int = 0
    """How often the sound is played after itself, for formats whose pages would hold all of it."""
    repeats: int = 1

    @property
    def directory(self) -> Path:
        return CORPUS / self.name.replace(" ", "_").replace("/", "_")


@dataclass(frozen=True)
class CorpusFile:
    format: Format
    setting: str
    rate: int
    layout: str

    @property
    def path(self) -> Path:
        return self.format.directory / f"{self.setting}_{self.rate}_{self.layout}{self.format.suffix}"

    @property
    def channels(self) -> int:
        return CHANNELS[self.layout]

    @property
    def samples(self) -> int:
        """Of one channel."""
        return round((4 * PART_SECONDS + LAST_PART_SECONDS) * self.rate) * self.format.repeats


def pcm(*codecs: str) -> dict[str, list[str]]:
    return {codec.removeprefix("pcm_"): ["-c:a", codec] for codec in codecs}


def rates_of_bits(codec: str, *kilobits: int) -> dict[str, list[str]]:
    return {f"{codec}_{rate}k": ["-c:a", codec, "-b:a", f"{rate}k"] for rate in kilobits}


FLAC_16 = ["-c:a", "flac", "-sample_fmt", "s16"]
FLAC_24 = ["-c:a", "flac", "-sample_fmt", "s32", "-bits_per_raw_sample", "24"]
FLAC_SETTINGS = {
    "s16_level_0": [*FLAC_16, "-compression_level", "0"],
    "s16_level_5": [*FLAC_16, "-compression_level", "5"],
    "s16_level_12": [*FLAC_16, "-compression_level", "12"],
    "s16_short_frames": [*FLAC_16, "-frame_size", "192"],
    "s24_level_5": [*FLAC_24, "-compression_level", "5"],
    "s24_level_12": [*FLAC_24, "-compression_level", "12"],
}
PCM_LITTLE = ("pcm_s16le", "pcm_s24le", "pcm_s32le", "pcm_f32le", "pcm_f64le", "pcm_alaw", "pcm_mulaw")
PCM_BIG = ("pcm_s8", "pcm_s16be", "pcm_s24be", "pcm_s32be", "pcm_f32be", "pcm_f64be", "pcm_alaw", "pcm_mulaw")
STUDIO_PCM = {
    name: ["-c:a", "s302m", "-strict", "-2", "-sample_fmt", sample_format]
    for name, sample_format in {"s16": "s16", "s24": "s32"}.items()
}
MP3 = {
    **rates_of_bits("libmp3lame", 32, 64),
    "variable": ["-c:a", "libmp3lame", "-q:a", "4"],
    "average": ["-c:a", "libmp3lame", "-b:a", "56k", "-abr", "1"],
    "plain_stereo": ["-c:a", "libmp3lame", "-b:a", "64k", "-joint_stereo", "0"],
}
NO_NOISE = ["-aac_pns", "0"]
"""Bands of noise are filled with random numbers, which every decoder makes in its own way."""
AAC = {
    **{name: [*setting, *NO_NOISE] for name, setting in rates_of_bits("aac", 64, 160).items()},
    "fast": ["-c:a", "aac", "-aac_coder", "fast", *NO_NOISE],
}
HE_CORE = ["-c:a", "aac", "-ar", "22050", *NO_NOISE, "-b:a", "32k"]
HE_AAC_V2 = "v2"
HE_AAC = {"v1": HE_CORE, HE_AAC_V2: [*HE_CORE, "-ac", "1"]}
"""The second one makes two channels from one."""
ALAC = {"s16": ["-c:a", "alac", "-sample_fmt", "s16p"], "s24": ["-c:a", "alac", "-sample_fmt", "s32p"]}
VORBIS = {f"quality_{quality}": ["-c:a", "libvorbis", "-q:a", str(quality)] for quality in (0, 5, 10)}
OPUS = {
    "music": ["-c:a", "libopus", "-b:a", "96k"],
    "music_32k": ["-c:a", "libopus", "-b:a", "32k"],
    "music_256k": ["-c:a", "libopus", "-b:a", "256k"],
    "music_2.5ms": ["-c:a", "libopus", "-b:a", "128k", "-frame_duration", "2.5"],
    "music_5ms": ["-c:a", "libopus", "-b:a", "96k", "-frame_duration", "5"],
    "music_10ms": ["-c:a", "libopus", "-b:a", "64k", "-frame_duration", "10"],
    "hybrid": ["-c:a", "libopus", "-b:a", "28k", "-application", "voip"],
    "hybrid_10ms": ["-c:a", "libopus", "-b:a", "36k", "-application", "voip", "-frame_duration", "10"],
    "speech": ["-c:a", "libopus", "-b:a", "20k", "-application", "voip"],
}
OPUS_USUAL_FRAMES = {name: setting for name, setting in OPUS.items() if "-frame_duration" not in setting}
"""Shorter ones have another delay."""
SPEEX_FLASH = {f"quality_{quality}": ["-c:a", "libspeex", "-cbr_quality", str(quality)] for quality in range(11)}
SPEEX = {
    **SPEEX_FLASH,
    "variable": ["-c:a", "libspeex", "-q:a", "6"],
    "pauses": ["-c:a", "libspeex", "-cbr_quality", "6", "-vad", "1", "-dtx", "1"],
    "three_frames": ["-c:a", "libspeex", "-frames_per_packet", "3"],
}
SPEECH = ["-c:a", "libopus", "-application", "voip"]
OPUS_SPEECH = {
    "12k": [*SPEECH, "-b:a", "12k"],
    "10ms": [*SPEECH, "-b:a", "16k", "-frame_duration", "10"],
    "60ms": [*SPEECH, "-b:a", "14k", "-frame_duration", "60"],
    "redundant": [*SPEECH, "-b:a", "20k", "-fec", "1", "-packet_loss", "20"],
}
"""At low sample rates the encoder mostly chooses linear prediction."""
WAVPACK = {
    name: ["-sample_fmt", form] for name, form in (("u8", "u8p"), ("s16", "s16p"), ("s32", "s32p"), ("f32", "fltp"))
}
AC3 = rates_of_bits("ac3", 192, 448)
EAC3 = rates_of_bits("eac3", 192, 448)
SURROUND_OF_AC3 = ("mono", "stereo", "quad", "5.1")
MLP = ["-c:a", "mlp", "-strict", "-2", "-sample_fmt"]
AAC_160K = {"160k": ["-c:a", "aac", "-b:a", "160k", *NO_NOISE]}
MP3_128K = {"128k": ["-c:a", "libmp3lame", "-b:a", "128k"]}
MP2_192K = {"192k": ["-c:a", "mp2", "-b:a", "192k"]}
AC3_192K = {"192k": ["-c:a", "ac3", "-b:a", "192k"]}
FRAGMENTS = ["-movflags", "delay_moov+default_base_moof", "-frag_duration", "500000"]
"""As files for the web, half a second in each."""

FORMATS = [
    Format("wav pcm", ".wav", pcm("pcm_u8", *PCM_LITTLE), HIGH, SURROUND),
    Format("rf64 pcm", ".wav", pcm(*PCM_LITTLE), COMMON, SURROUND, options=["-rf64", "always"]),
    Format("wave64 pcm", ".w64", pcm("pcm_u8", *PCM_LITTLE), COMMON, SURROUND),
    Format("aiff pcm", ".aiff", pcm(*PCM_BIG[:4]), HIGH, SURROUND),
    Format("aiff-c pcm", ".aifc", pcm("pcm_s16le", *PCM_BIG[4:]), HIGH, SURROUND, options=["-f", "aiff"]),
    Format("au pcm", ".au", pcm(*PCM_BIG), COMMON, SURROUND),
    Format("flac", ".flac", FLAC_SETTINGS, (8000, 44100, 96000), SURROUND),
    Format("mpeg layer 2", ".mp2", rates_of_bits("libtwolame", 128, 256), (32000, *COMMON), is_lossy=True),
    Format("mp3", ".mp3", rates_of_bits("libmp3lame", 128, 320) | MP3, (32000, *COMMON), is_lossy=True),
    Format("mp3 low rates", ".mp3", MP3, MPEG_2_AND_2_5, is_lossy=True),
    Format("ogg vorbis", ".ogg", VORBIS, (8000, *COMMON), SURROUND, is_lossy=True),
    Format("ogg flac", ".oga", {"s16": FLAC_16, "s24": FLAC_24}),
    Format("aac adts", ".aac", AAC, (8000, *COMMON), ("mono", "stereo", "5.1"), is_lossy=True),
    Format("mp4 aac", ".m4a", AAC, (8000, *COMMON), ("mono", "stereo", "5.1"), is_lossy=True),
    Format("he-aac adts", ".aac", HE_AAC, (44100,), ("stereo",), is_lossy=True, has_high_bands=True),
    Format("mp4 he-aac", ".m4a", HE_AAC, (44100,), ("stereo",), is_lossy=True, has_high_bands=True),
    Format("matroska he-aac", ".mka", HE_AAC, (44100,), ("stereo",), is_lossy=True, has_high_bands=True),
    Format("flv he-aac", ".flv", HE_AAC, (44100,), ("stereo",), is_lossy=True, has_high_bands=True),
    Format("mpeg-ts he-aac", ".ts", HE_AAC, (44100,), ("stereo",), is_lossy=True, has_high_bands=True),
    Format("mp4 aac fragments", ".m4a", AAC_160K, is_lossy=True, options=FRAGMENTS),
    Format("mp4 flac fragments", ".mp4", {"s16": FLAC_16}, options=FRAGMENTS),
    Format("mp4 opus fragments", ".mp4", OPUS_USUAL_FRAMES, (48000,), is_lossy=True, is_opus=True, options=FRAGMENTS),
    Format("mp4 vorbis", ".mp4", VORBIS, is_lossy=True),
    Format("mp4 alac", ".m4a", ALAC),
    Format("mp4 flac", ".mp4", {"s16": FLAC_16, "s24": FLAC_24}),
    Format("mp4 mp3", ".mp4", rates_of_bits("libmp3lame", 128), is_lossy=True),
    Format("matroska flac", ".mka", {"s16": FLAC_16, "s24": FLAC_24}),
    Format("matroska pcm", ".mka", pcm("pcm_s16le", "pcm_s24le", "pcm_f32le")),
    Format("webm opus", ".webm", OPUS, (48000,), is_lossy=True, is_opus=True),
    Format("webm opus speech", ".webm", OPUS_SPEECH, (8000, 12000, 16000), is_lossy=True, is_opus=True),
    Format("webm vorbis", ".webm", VORBIS, is_lossy=True),
    Format("caf pcm", ".caf", pcm("pcm_s16le", "pcm_s16be", "pcm_s24be", "pcm_f32be")),
    Format("caf alac", ".caf", ALAC),
    Format("wav adpcm", ".wav", pcm("adpcm_ms", "adpcm_ima_wav"), (*NARROW, *COMMON), is_lossy=True),
    Format("mov adpcm", ".mov", pcm("adpcm_ima_qt"), (*NARROW, *COMMON), is_lossy=True),
    Format("caf adpcm", ".caf", pcm("adpcm_ima_qt"), (*NARROW, *COMMON)),
    Format("aiff-c adpcm", ".aifc", pcm("adpcm_ima_qt"), (*NARROW, *COMMON), options=["-f", "aiff"]),
    Format("ogg opus", ".opus", OPUS, (48000,), ("mono", "stereo", "5.1"), is_lossy=True, is_opus=True),
    Format("ogg opus speech", ".opus", OPUS_SPEECH, (8000, 12000, 16000), is_lossy=True, is_opus=True),
    Format("caf opus speech", ".caf", OPUS_SPEECH, (8000, 12000, 16000), is_lossy=True, is_opus=True),
    Format("ac-3", ".ac3", AC3, (32000, *COMMON), SURROUND_OF_AC3, is_lossy=True, has_noise=True),
    Format("e-ac-3", ".eac3", EAC3, (32000, *COMMON), SURROUND_OF_AC3, is_lossy=True, has_noise=True),
    Format("mp4 ac-3", ".m4a", AC3, COMMON, SURROUND_OF_AC3, is_lossy=True, has_noise=True),
    Format("mp4 e-ac-3", ".mp4", EAC3, COMMON, SURROUND_OF_AC3, is_lossy=True, has_noise=True),
    Format("matroska ac-3", ".mka", AC3, COMMON, SURROUND_OF_AC3, is_lossy=True, has_noise=True),
    Format("matroska e-ac-3", ".mka", EAC3, COMMON, SURROUND_OF_AC3, is_lossy=True, has_noise=True),
    Format(
        "dts", ".dts", {"core": ["-c:a", "dca", "-strict", "-2", "-b:a", "768k"]}, COMMON, ("stereo",), is_lossy=True
    ),
    Format("truehd", ".thd", {"s24": ["-c:a", "truehd", "-strict", "-2"]}, (48000,), ("stereo", "5.1")),
    Format("mlp", ".mlp", {"s16": [*MLP, "s16p"], "s24": [*MLP, "s32p"]}, (44100, 96000), ("stereo", "5.1")),
    Format("matroska truehd", ".mka", {"s16": ["-c:a", "truehd", "-strict", "-2", "-sample_fmt", "s16p"]}, (48000,)),
    Format("tta", ".tta", {"s16": ["-c:a", "tta"], "s24": ["-c:a", "tta", "-sample_fmt", "s32"]}),
    Format("ogg speex", ".spx", SPEEX, (8000, 16000, 32000), is_lossy=True, is_speex=True, is_clipped=True, repeats=4),
    Format("flv speex", ".flv", SPEEX_FLASH, (16000,), ("mono",), is_lossy=True, is_speex=True, is_clipped=True),
    Format(
        "sbc",
        ".sbc",
        {
            "low": ["-c:a", "sbc", "-b:a", "96k"],
            "high": ["-c:a", "sbc", "-b:a", "264k"],
            "short": ["-c:a", "sbc", "-b:a", "256k", "-sbc_delay", "0.003"],
        },
        (16000, 32000, *COMMON),
        is_lossy=True,
        is_clipped=True,
    ),
    Format(
        "flv nellymoser",
        ".flv",
        {"default": ["-c:a", "nellymoser"]},
        (8000, 11025, 16000, 22050, 44100),
        ("mono",),
        is_lossy=True,
        has_random_signs=True,
    ),
    Format("wav dfpwm", ".wav", {"default": ["-c:a", "dfpwm"]}, (8000, 48000), ("mono",)),
    Format("wavpack", ".wv", WAVPACK, (8000, 44100, 96000), SURROUND),
    Format("adx", ".adx", pcm("adpcm_adx"), (*NARROW, *COMMON)),
    Format("wav g.722", ".wav", {"64k": ["-c:a", "g722"]}, (16000,), ("mono",)),
    Format("flv mp3", ".flv", MP3_128K, (44100,), is_lossy=True),
    Format("flv aac", ".flv", AAC_160K, is_lossy=True),
    Format("flv opus", ".flv", OPUS, (48000,), is_lossy=True, is_opus=True),
    Format("flv adpcm", ".flv", pcm("adpcm_swf"), (11025, 22050, 44100), is_lossy=True),
    Format("flv pcm", ".flv", {"s16": ["-c:a", "pcm_s16le"]}, (44100,)),
    Format("wav mp3", ".wav", MP3_128K, is_lossy=True),
    Format("wav ac-3", ".wav", AC3_192K, is_lossy=True),
    Format("wav yamaha adpcm", ".wav", pcm("adpcm_yamaha"), is_lossy=True),
    Format("wave64 adpcm", ".w64", pcm("adpcm_ms", "adpcm_ima_wav"), is_lossy=True),
    Format("mpeg-ts mp2", ".ts", MP2_192K, is_lossy=True),
    Format("mpeg-ts ac-3", ".ts", AC3_192K, is_lossy=True),
    Format("mpeg-ts aac", ".ts", AAC_160K, is_lossy=True),
    Format("mpeg-ts latm", ".ts", AAC_160K, is_lossy=True, options=["-mpegts_flags", "latm"]),
    Format("mpeg-ts studio pcm", ".ts", STUDIO_PCM, (48000,), ("stereo", "5.1")),
    Format("mpeg-ts opus", ".ts", OPUS_USUAL_FRAMES, (48000,), is_lossy=True, is_opus=True, played_delay=312),
    Format("program stream mp2", ".mpg", MP2_192K, is_lossy=True),
    Format("program stream ac-3", ".vob", AC3_192K, (48000,), is_lossy=True, has_noise=True),
    Format("program stream pcm", ".vob", pcm("pcm_s16be"), (48000,)),
    Format("avi pcm", ".avi", pcm("pcm_u8", "pcm_s16le", "pcm_s24le", "pcm_alaw")),
    Format("avi adpcm", ".avi", pcm("adpcm_ms", "adpcm_ima_wav"), is_lossy=True),
    Format("avi mp3", ".avi", MP3_128K, is_lossy=True),
    Format("avi aac", ".avi", AAC_160K, is_lossy=True),
    Format("avi ac-3", ".avi", AC3_192K, is_lossy=True, has_noise=True),
    Format("mov pcm", ".mov", pcm("pcm_u8", "pcm_s16le", "pcm_s16be", "pcm_s24be", "pcm_f32le"), COMMON, SURROUND),
    Format("mp4 opus", ".mp4", OPUS, (48000,), ("mono", "stereo", "5.1"), is_lossy=True, is_opus=True),
    Format("matroska aac", ".mka", AAC, COMMON, ("mono", "stereo", "5.1"), is_lossy=True, played_delay=1024),
    Format("matroska mp3", ".mka", MP3_128K, is_lossy=True, played_delay=1105),
    Format("matroska alac", ".mka", ALAC),
    Format("matroska wavpack", ".mka", {name: ["-c:a", "wavpack", *form] for name, form in WAVPACK.items()}, (44100,)),
]


def files_of(sound_format: Format) -> list[CorpusFile]:
    combinations = product(sound_format.settings, sound_format.rates, sound_format.layouts)
    return [CorpusFile(sound_format, *combination) for combination in combinations]


def expression(channel: int, rate: int) -> str:
    """One after another: a melody with attacks, a sweep to the highest frequency, noise, a click in silence, a clipped tone."""
    part = PART_SECONDS
    local = f"mod(t,{part})"
    tone = 220 * (channel + 2)
    melody = f"0.6*exp(-12*mod(t,0.125))*sin(2*PI*{tone}*(1+floor(t*8)/4)*t)+0.05*sin(2*PI*{3 * tone}*t)"
    sweep = f"0.5*sin(2*PI*{rate / 4 / part}*{local}*{local}+{channel})"
    noise = f"0.8*random({channel})-0.4"
    click = f"0.9*between(t,{3.5 * part},{3.5 * part + 0.0005})"
    clipped = f"clip(1.5*sin(2*PI*{tone / 2}*t),-1,1)"
    parts = [melody, sweep, noise, click]
    nested = clipped
    for index in reversed(range(len(parts))):
        nested = f"if(lt(t,{(index + 1) * part}),{parts[index]},{nested})"
    return nested


def master(rate: int, layout: str) -> Path:
    return MASTERS / f"{rate}_{layout}.wav"


def ffmpeg(arguments: list[str], output: Path) -> str | None:
    """Writes the output only when it is complete. Returns what went wrong."""
    if output.exists():
        return None
    output.parent.mkdir(parents=True, exist_ok=True)
    unfinished = output.with_name(f"unfinished_{output.name}")
    result = subprocess.run(["ffmpeg", "-v", "error", "-y", *arguments, str(unfinished)], capture_output=True)
    if result.returncode != 0:
        unfinished.unlink(missing_ok=True)
        return f"{output.relative_to(CORPUS)}: {result.stderr.decode().strip().splitlines()[0]}"
    unfinished.rename(output)
    return None


def make_master(rate: int, layout: str) -> str | None:
    channels = "|".join(expression(channel, rate) for channel in range(CHANNELS[layout]))
    seconds = 4 * PART_SECONDS + LAST_PART_SECONDS
    graph = f"aevalsrc='{channels}':s={rate}:c={layout}:d={seconds}"
    return ffmpeg(["-f", "lavfi", "-i", graph, "-c:a", "pcm_f64le"], master(rate, layout))


def make_he_aac(file: CorpusFile, source: list[str]) -> str | None:
    core = file.path.with_name(f"core_{file.setting}.adts")
    if failure := ffmpeg([*source, *file.format.settings[file.setting], "-f", "adts"], core):
        return failure
    is_from_one = file.setting == HE_AAC_V2
    whole = core.with_suffix(".aac.tmp")
    whole.write_bytes(with_high_bands(core.read_bytes(), channels=1 if is_from_one else 2, has_stereo=is_from_one))
    return ffmpeg(["-f", "aac", "-i", str(whole), "-c", "copy"], file.path)


def make_file(file: CorpusFile) -> str | None:
    loops = ["-stream_loop", str(file.format.repeats - 1)]
    source = [*loops, "-i", str(master(file.rate, file.layout)), "-map_metadata", "-1"]
    if file.format.has_high_bands:
        return make_he_aac(file, source)
    return ffmpeg([*source, *file.format.settings[file.setting], *file.format.options], file.path)


def generate(formats: list[Format]) -> list[str]:
    """Makes the files that are missing. Returns the failures of ffmpeg."""
    files = [file for sound_format in formats for file in files_of(sound_format)]
    with ThreadPoolExecutor() as pool:
        masters = {(file.rate, file.layout) for file in files}
        failures = list(pool.map(lambda key: make_master(*key), sorted(masters)))
        failures += pool.map(make_file, files)
    return [failure for failure in failures if failure]
