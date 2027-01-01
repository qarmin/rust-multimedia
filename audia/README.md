# audia

Pure-Rust audio library in one crate: it reads containers, decodes the codecs inside them, checks whether files are intact, repairs damaged ones, cuts out parts, reads and writes tags, computes hashes and finds similar files. No C or C++ code and no external programs at run time. Every container and codec sits behind its own cargo feature. It is the audio counterpart of [imagia](https://github.com/qarmin/rust-multimedia/tree/main/imagia) (pictures) and [vidia](https://github.com/qarmin/rust-multimedia/tree/main/vidia) (video).

The project is at an early stage and not on crates.io yet: [`docs/TODO.md`](docs/TODO.md) lists what is missing.

## Formats

Every line is a cargo feature. All of them are on by default, `containers` and `codecs` are the groups.

| container | files | read | write |
|---|---|---|---|
| `wav` | RIFF WAVE with PCM, ADPCM, MPEG audio, AC-3, E-AC-3, DTS or AAC in ADTS or LATM (the last one in builds with `mpegts`), or with these frames packed for a digital output (IEC 61937), also big endian (RIFX) and long (RF64, BW64); Sony Wave64 | yes | PCM in WAV and RF64 |
| `adx` | CRI ADX (`.adx`), sound of games | yes | no |
| `aiff` | AIFF and AIFF-C | yes | no |
| `au` | AU of Sun and NeXT (`.au`, `.snd`) with PCM, A-law, mu-law, G.722 or G.726 | yes | no |
| `gsm` | Bare frames of GSM 06.10 (`.gsm`) | yes | no |
| `dsd` | DSF and DSDIFF (`.dsf`, `.dff`) of DSD, as from SACDs; not compressed with DST | yes | no |
| `flac` | native FLAC, also pieces of a stream without its start | yes | no |
| `ogg` | Ogg with Vorbis, FLAC, Opus or Speex (`.spx`), also chained and mixed with video | yes | no |
| `mp3` | MPEG audio (`.mp3`, `.mp2`, `.mp1`), also cut, joined and in the free format | yes | no |
| `caf` | Core Audio Format with PCM, ADPCM, ALAC, AAC, AC-3, E-AC-3 or MPEG audio | yes | no |
| `matroska` | Matroska and WebM (`.mka`, `.mkv`, `.webm`) with PCM, ADPCM, ALAC, FLAC, MPEG audio, AAC, AC-3, E-AC-3, TrueHD, MLP, Vorbis, Opus or WavPack, also next to video | yes | no |
| `aac` | AAC in ADTS (`.aac`), also cut and joined | yes | no |
| `ac3` | files of nothing but AC-3 or E-AC-3 (`.ac3`, `.eac3`), also cut and with the other order of bytes | yes | no |
| `sbc` | files of nothing but SBC (`.sbc`), the codec of Bluetooth | yes | no |
| `truehd` | files of nothing but Dolby TrueHD or MLP (`.thd`, `.mlp`) | yes | no |
| `dts` | DTS and DTS-HD with a core, also as bare files (`.dts`): length, structure, tags, hash of the coded sound, repair and cut; `.dtshd` without tags, repair and cut; the sound is not decoded | partly | no |
| `mp4` | MP4, M4A and MOV with AAC, AC-3, E-AC-3, TrueHD, ALAC, FLAC, Opus, MPEG audio, PCM or ADPCM, also in fragments and next to video | yes | no |
| `flv` | Flash Video (`.flv`) with AAC, MP3, Nellymoser, Speex, PCM, A-law or mu-law, in the newer form (Enhanced RTMP) also with Opus, FLAC, AC-3 or E-AC-3 | yes | no |
| `avi` | AVI (`.avi`) with PCM, ADPCM, MPEG audio, AAC or AC-3 | yes | no |
| `mpegps` | MPEG program streams (`.mpg`, `.vob`), as on DVDs, with MPEG audio, AC-3, E-AC-3 or PCM | yes | no |
| `mpegts` | MPEG-TS (`.ts`, `.m2ts`), as in broadcasts and HLS, with MPEG audio, AAC in ADTS or LATM, AC-3, E-AC-3, DTS or Opus, and PCM as on Blu-ray and in studios (SMPTE ST 302) | yes | no |
| `wavpack` | WavPack (`.wv`), lossless and hybrid; correction files (`.wvc`) are not read | yes | no |
| `ape` | Monkey's Audio (`.ape`), from version 3.93 on | yes | no |
| `tta` | True Audio (`.tta`): length, structure with the checksum of every frame, tags, hash of the coded sound, repair and cut; the sound is not decoded | partly | no |
| `musepack` | Musepack (`.mpc`), versions 7 and 8 | yes | no |
| `asf` | WMA (`.wma`, `.asf`): length, structure, tags and hash of the coded sound; the sound is not decoded | partly | no |

| codec | decodes |
|---|---|
| `pcm` | integers of 1 to 32 bits, floating point of 32 and 64 bits, A-law and mu-law |
| `adpcm` | ADPCM of Microsoft and IMA in WAV, MOV, CAF and AIFF-C (`ima4`), of CRI ADX, and of ITU-T (G.722 and G.726, also in AU), Yamaha, Creative and Dialogic in WAV, of Flash in FLV; DFPWM 1a in WAV |
| `dsd` | DSD of every rate, as PCM with a 32th of it (88.2 kHz for DSD64) and floating point |
| `alac` | Apple Lossless with 16 to 32 bits, up to 8 channels |
| `flac` | FLAC with 4 to 32 bits, all of RFC 9639 |
| `wavpack` | WavPack with integers of 8 to 32 bits and floating point, without DSD; of hybrid files the lossy part |
| `ape` | Monkey's Audio with 8 to 32 bits and floating point, all levels, up to 32 channels |
| `vorbis` | Vorbis I |
| `opus` | Opus: speech (SILK), music (CELT) and both together (hybrid), with up to 255 channels, also ambisonics with a matrix (played as they are, not turned into speakers); the same samples as libopus |
| `aac` | AAC-LC and Main, HE-AAC v1 and v2 |
| `ac3` | AC-3 and E-AC-3 (Dolby Digital and Dolby Digital Plus) with up to 7.1 channels, without enhanced coupling |
| `sbc` | SBC with 4 and 8 bands, all modes of the channels |
| `truehd` | Dolby TrueHD and MLP, the sound without loss of Blu-ray and DVD-Audio, with up to 7.1 channels; objects of Atmos and the noise that some streams add are left out |
| `gsm` | GSM 06.10 at full rate, speech of telephones, in its own files, WAV, AVI, Matroska (the form of Microsoft), MOV, CAF and AIFF-C |
| `nellymoser` | Nellymoser Asao, speech in files of Flash |
| `musepack` | Musepack, streams of versions 7 and 8 |
| `speex` | Speex in narrow, wide and ultra wide band, mono and intensity stereo; the same sound as libspeex |
| `mp3` | layers I, II and III of MPEG 1, 2 and 2.5, without the gaps that encoders add |

The feature `check` adds the verdict about a file, `repair` writes a new file from what is left of a damaged one (WAV, AIFF, ADX, AU, GSM, DSF, DSDIFF, FLAC, MPEG audio, AAC in ADTS, AC-3 and E-AC-3, SBC, TrueHD and MLP, Ogg with Vorbis, FLAC, Opus or Speex, MP4, CAF, Matroska, FLV, AVI, MPEG-TS, MPEG program streams, WavPack, Monkey's Audio, Musepack, TTA and DTS, also when they are cut, miss bytes or have wrong tables), `cut` copies a part of a file without encoding it again (all of these, also WAV with MPEG audio or AC-3) and tells where exactly it begins and ends, `tags` reads and writes tags (ID3v1, ID3v2, APEv2, Vorbis Comment, MP4, RIFF INFO, and those of WMA, CAF and Matroska), `hash` computes hashes of the sound that do not change with the tags, `fingerprint` computes acoustic fingerprints equal to those of Chromaprint, compares them and finds similar files among many, `analyze` measures loudness (EBU R 128, ReplayGain 2.0), true peaks, the DC offset, clipping and silence, also of a whole album, describes the shape of the wave for players and editors, writes the gain into tags, and tells where the spectrum ends, which often shows that a lossless file was made from a lossy one, `mmap` adds a source that maps a file into memory, `simd` decodes AAC, Vorbis and FLAC faster on processors with AVX2, with the same result. `serde`, which is not on by default, stores all of these results, fingerprints and hashes.

The library also builds without the standard library: `default-features = false, features = ["alloc", "containers", "codecs"]` leaves all demuxers and decoders, and `check`, `hash`, `analyze` and `fingerprint` can be added; they then read bytes in memory or an own `Source`. Other builds without the default features need the feature `std`.

## Quick start

In a clone of the repository, inside `audia/`:

```sh
just run info music.wav                                     # container, codec, format, length
just run info --json music.wav other.wav                    # the same, one JSON object for each file
just runr check *.flac                                      # intact, damaged or unsupported, and where the damage is
just runr repair *.flac                                     # writes name.repaired.flac for each damaged file
just runr repair --reference good.m4a cut.m4a               # an MP4, WAV or Ogg without its description, with a good one of the same recorder
just runr cut song.mp3 --start 30 --end 60 -o part.mp3      # copies a part without encoding, prints its exact ends
just runr split album.flac --chapters album.cue -o songs     # one file for each song, with its title and number; without --chapters those of the file
just runr hash *.flac *.wav                                 # MD5 of the coded and of the decoded sound
just runr tags song.mp3                                     # every tag of the file, with all fields and pictures
just runr tags --chapters list.txt book.m4b                 # chapters, lines such as 1:02:03.5 Title
just runr tags --set title=Name --remove comment song.mp3   # changes the file, the sound stays as it is
just runr compare song.flac album.mp3                       # parts that sound the same, with their times
just runr similar *.mp3 *.flac                              # all pairs of files that share a part
just runr analyze *.flac                                    # loudness, peaks, DC offset, clipping, silence, end of the spectrum
just runr waveform --parts 800 --mono --json song.mp3        # smallest, largest and RMS values for a picture of the wave
just runr decode music.wav -o out.wav                       # exactly the samples of the codec
just runr decode music.wav -o - --raw --format f32 --start 10 --duration 5 > part.f32
just runr decode film.mkv -o film.wav --format s16 --mix stereo   # surround on two loudspeakers
curl -s https://example.com/radio.mp3 | just runr decode - -o radio.wav --duration 60
just runr decode talk.m4a -o - --raw --mix mono --rate 16000 --format f32   # what speech recognition takes
```

Exit codes are 0 for good files, 1 for damaged, 2 for unsupported ones, 3 when something else failed and 130 when Ctrl+C stopped the work, which leaves nothing half written behind.

```rust
let mut reader = audia::AudioReader::open("music.wav")?;
while let Some(block) = reader.next_block()? {
    println!("{:?}: {} at {} Hz", block.time(), block.spec.channels, block.spec.sample_rate);
    play(block.samples); // interleaved f32
}
for problem in reader.problems().listed() {
    println!("{problem}"); // damage that was replaced by silence
}
```

`StreamSource` reads what only goes forward, such as standard input or internet radio (WAV, AU, FLAC, MPEG audio, AAC, AC-3, Ogg, Matroska with WebM, MPEG-TS, FLV, and MP4 whose description stands in front); `RadioReader` takes the titles out that stations put between the sound.

`into_samples::<i16>()` changes the type of the samples, `next_native()` returns them exactly as the codec holds them, `seek()` goes to an exact sample. `ReaderOptions` can also mix the channels down, change the sample rate and let the sound go on through short gaps. [`examples/check_files.rs`](examples/check_files.rs) and [`examples/similar_files.rs`](examples/similar_files.rs) show how an application works on many files at once, with progress and a button to stop.

## Development

`just` lists the recipes: `just test`, `just lint`, `just fix`, `just samples`, `just corpus`, `just damage`, `just fuzz`.

## Documentation

- [`docs/results/FORMATS.md`](docs/results/FORMATS.md) every format compared with ffmpeg, [`docs/results/DAMAGE.md`](docs/results/DAMAGE.md) damage found and repaired, [`docs/results/SPEED.md`](docs/results/SPEED.md) speed next to Symphonia, [`docs/results/CANCEL.md`](docs/results/CANCEL.md) how fast every operation stops in large files
- [`docs/MIGRATION.md`](docs/MIGRATION.md) which calls of symphonia, lofty and rusty-chromaprint are replaced by which
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) modules, data flow and the interfaces between them
- [`docs/DECISIONS.md`](docs/DECISIONS.md) design decisions and open questions
- [`docs/COMPARISONS.md`](docs/COMPARISONS.md) next to other crates
- [`docs/SOURCES.md`](docs/SOURCES.md) what each format was written from

## License

MIT (`LICENSE_MIT_CODE`), with tables and constants under BSD-3-Clause for the decoders of Opus (from libopus), Speex (from libspeex), Musepack (from libmpcdec) and Monkey's Audio (from its SDK), so the whole is `MIT AND BSD-3-Clause`: a program that contains the library has to show their notices. They are in `LICENSE_THIRD_PARTY`, together with those of all other tables copied from permissively licensed code.
