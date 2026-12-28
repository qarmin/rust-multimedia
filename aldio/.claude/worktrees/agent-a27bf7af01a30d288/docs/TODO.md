# TODO

Everything here belongs to the first release unless marked otherwise. The areas are listed in the order of work. A format is finished when it has a demuxer, decoder, check, repair, tags, hashes, samples, corpus cases and a fuzz target.

## Foundation

- repair: a single wrong bit of FLAC in Ogg, Matroska without checksums and MP4 could be found as in bare FLAC, by the checksum of the frame and the MD5 of the description
- FLAC: right times after a seek in a file whose sample rate changes; a stream that starts in the middle of a frame is not recognized
- WAV, Wave64, AIFF: integers of 64 bits; other codecs than these, PCM and ADPCM in WAV
- AIFF: channel layouts of `CHAN` whose order is not that of WAV are read as unknown channels
- MPEG audio, ADTS and AC-3: damage within the first three frames makes `check` and `repair` take the whole ones in front of it for foreign bytes, which shortens the sound; in WAV the place of the first frame is known
- CAF without its start, repair: the table of packets at the end would give back Opus and ALAC, nothing uses it yet
- WAV with MPEG audio or AC-3, repair: bytes that are missing do not become silence, although the size of the sound tells how many they were
- WAV with MPEG audio: the chunk `fact` is not used and stays as it was in a repaired file, ffmpeg cuts the sound where it ends; programs disagree whether it counts the delay of the encoder
- `analyze`: with a sample rate of more than 1 GHz, which only hostile files have, a place of one sample has the same start and end, because times are whole nanoseconds
- `AudioReader`: an option to keep the delay and padding of the encoder
- speed without the feature `simd` or on processors without AVX2: AAC and Vorbis reach about 0.86 of the speed of Symphonia; nothing was measured on ARM
- speed of HE-AAC and ALAC: the bands of `codecs/aac/sbr/` and the codes and predictor of ALAC do not use `simd::dispatch!` yet
- PCM whose headers have one wrong byte (the name of a chunk, the number of channels) is reported, but not repaired, see `results/DAMAGE.md`
- `check` of a format that has no demuxer: known signatures such as Matroska should be named in the message
- stopping: opening a file on a sleeping disk can take longer than 50 ms, and `aldio decode` writes its file without a thread of its own (`slow_file.rs`), so there a busy disk holds up the writes as well
- stopping: packets of up to 64 MiB, which only a hostile file has, are decoded without a look at the flag
- progress: it stands still at the end of a change of tags while the system brings the new file to the disk

## Common formats

- MPEG audio, recognition: a torn piece of a few frames (879 bytes, found by the fuzz target `repair`) is taken for an MP4 without `moov`; the repair then silences one frame and still calls the result damaged
- MPEG audio: the checksum of the music in the LAME tag is not compared
- MPEG audio, verify: files of real encoders (FhG, Xing, iTunes, old LAME) with odd Info frames; ID3v2 tags whose size is wrong
- Ogg: links that follow each other with the same number of their streams are only told apart when one begins in the last 128 KiB of the file
- Ogg: the old form of FLAC in Ogg, whose first packet is `fLaC`
- Ogg, repair: files with several streams (video, several tracks); a page of headers with more than one wrong byte makes a link unreadable, even when only the comments or the cover in it are hit; whole frames of FLAC in a damaged page could be kept, because they have their own checksums (a file whose first page with FLAC is damaged is only read by `repair`, which searches for them)
- Vorbis, verify: floor 0 (written from the specification, no encoder of today uses it); residue 0
- AAC: coupled channels, frames of 960 samples and the types Main, SSR and LTP are unsupported. The streams `al07_*` of ISO/IEC 14496-26 test the first, those with `sf` in their names the second
- AAC, verify: checksums of ADTS; the checksum of the high frequencies of HE-AAC is skipped
- HE-AAC v2: the differences of phase and the 34 fine bands that the unrestricted form of parametric stereo adds (waveforms `al_sbr_ps_04_ur` and `al_sbr_ps_06_ur`). The filters that split the lowest bands for it are only a table of the standard, and no code under MIT with them was found
- HE-AAC, repair: when several frames are lost, or the levels changed much in the lost one, the levels that the next frames build on are only guessed, and other decoders may complain about them until they are told anew. The high frequencies of these frames could be described anew
- MP3, repair: a file that lost pieces at several places only tells the sum, which is shared out evenly; the table for seeking in the Info frame could tell more
- HE-AAC, verify: why `al_sbr_ps_03` equals the unrestricted waveform, but not the one of the baseline (14 dB); one of the back channels in `al_sbr_cm_48_5` (rms 1.4e-3) and one in `al_sbr_cm_96_5` (6.5e-5) differ from the waveforms of ISO, the first one agrees with ffmpeg; `iTunSMPB` in files of iTunes, whose numbers may count samples of the core or of the output; the types ER (`aac_he` of DAB and DRM) are unsupported
- MP4 and CAF, repair: Vorbis and other codecs without a `Ruler` when tables are wrong; video next to sound in fragments; video in a file without `moov` (only sound is searched, and only until a million places were tried); a wrong number in a table that still leads to good sound is not noticed
- ADPCM, repair: when bytes are missing, the blocks behind the gap are read from a wrong place. The size of the step in the header of a block goes on from the block before, which would show where blocks begin again
- MP4, verify: a file of a phone without `moov`, with and without a reference
- MP4: of an edit list with several pieces only the start is respected
- MP4, verify: files of iTunes, phones and other encoders than ffmpeg
- tags: text chunks of AIFF (`NAME`, `AUTH`, `ANNO`), Wave64 and RF64 (writing), links of a chained Ogg behind the first one, Ogg whose headers are mixed with another stream; longer tags in MP4 with fragments; compressed frames of ID3v2 are kept but not read
- tags: ID3v2 at the end of a file and chapters are not read; synchronised lyrics and ratings are kept as they are but not shown
- tags, verify: files of iTunes, MusicBrainz Picard, Mp3tag and foobar2000
- fingerprints, verify: thresholds of `compare` with real music (covers, live versions, other masters), size and speed of the index with 100 000 files; `fpcalc` itself, compared so far with Chromaprint inside of ffmpeg
- fingerprints: tempo and pitch changes are not found

## Replacing Symphonia

- CAF: repair of files whose first chunks are damaged or missing; Opus without its table of packets, because nothing tells where a packet ends; FLAC, which ffmpeg writes under a name of its own
- ADPCM: those of Yamaha, Creative and Dialogic; IMA with 2, 3 or 5 bits.
- ADPCM, verify: files of Windows and of Apple programs, in which the coefficients or the size of the blocks differ
- CAF, verify: AAC, which ffmpeg does not write into it; files of Apple programs
- Opus: a frame that was not sent becomes silent at once instead of being replaced by similar sound; the copies of earlier frames (LBRR) are skipped and could repair a lost packet
- Opus: one channel is computed as two equal ones, which takes nearly twice the time it needs
- Matroska: packets compressed with zlib; seeking in a long file with video walks over all blocks up to the place, the element `Cues` would lead there at once
- Matroska, tags: those that belong to a single track, an edition or a chapter are kept but not shown, although some programs may write the tags of a song for its only track; tags that go to the end of the file copy all of it, although they could be appended in place; longer tags are refused when the segment cannot be walked through to its end (clusters of unknown size, damage) and when the table at the start has no free room behind it; the names should be compared with the list of the document about tags (draft-ietf-cellar-tags)
- Matroska, repair: a file without the description of its tracks loses Vorbis, PCM and ALAC, and pictures (a reference file could tell them, as for MP4); Opus with more than two channels is not recognized there; a wrong time of a cluster that lies later than the right one gives silence up to there, although its checksum is wrong and the next cluster tells better; a table with several places in one cluster only leads to the cluster
- Matroska, verify: files of mkvmerge, OBS and browsers (lacing, cut off starts of packets, unknown sizes), AAC without a configuration

- parts written from knowledge (see [SOURCES.md](SOURCES.md)): compare them with the documents that are free to read, Vorbis and Ogg of Xiph, RFC 3533, 8794 and 9559, the documents of id3.org, CAF and QuickTime of Apple

## Beyond Symphonia

- E-AC-3: enhanced coupling (clause E.2.5) is unsupported, no encoder that uses it was found; the correction in front of transients (clause E.2.7) is read but not applied; only the first program of a stream with several is played
- AC-3: the low rates of the versions 9 and 10, which ETSI TS 102 366 does not describe; streams with swapped bytes
- AC-3, verify: E-AC-3 with half of the usual sample rates and with frames of 2 or 3 blocks; two languages in one stream (mode 1+1); delta bit allocation. No files with them were at hand, only our own silent frames
- AC-3, repair: when bytes are missing in a bare file, the number of lost frames is only guessed from the bytes, so what follows moves in time (65 % right after 1000 to 5000 missing bytes, see `results/DAMAGE.md`); the first checksum of a frame could save its first two blocks
- DTS: ETSI TS 102 114 describes the whole core except for two tables which it leaves out for their size: D.10.1 (the 4096 vectors of the prediction) and D.10.2 (the 1024 vectors for high frequencies). Nearly every frame of the public streams that were probed uses at least one of them, so without a free source of the tables only length, structure and hashes can be written
- TrueHD and MLP: the crate `truehd` 0.9.0 (truehdd, Apache-2.0) may be read to learn the format: its licence, notes and changelog name no other program it was made from, and its terms are its own. Its code tables may not be copied (Apache-2.0 is not part of the exception in `DECISIONS.md`), unless they follow a rule. ffmpeg writes both formats, so samples are easy; Dolby has a public description of the outer structure ("Dolby TrueHD (MLP) high-level bitstream description"), which was not opened yet
- Speex: the sound. The manual (1.2) and RFC 5574 describe the decoder, but leave out the tables of the filters (LSP), gains and pulses, which may be taken from libspeex (BSD-3-Clause), see the exception in `DECISIONS.md`. Without it length, tags, `check` and repair work
- Speex, verify: the packets with nothing in them that a repair writes were only played with libspeex inside of ffmpeg; files with several frames in each packet and with extra headers
- SBC: mSBC, the form for speech over Bluetooth, begins with another byte and is not recognized. The checksum only covers the header and the levels, so wrong bits in the samples stay unnoticed; a damaged header of the last frame is taken for foreign bytes, which shortens the sound by one frame
- DFPWM: two channels, whose order of bits is not known, and bare files, which nothing tells from other data
- MPEG-TS: more than the first stream of sound and the first program; AAC in LATM and DTS inside of it, and private data without a descriptor, as which ffmpeg writes AAC into `.m2ts`; sound in front of the first tables is left out, so a file whose tables are lost cannot be read
- MPEG-TS, repair: the packets of other streams are copied with their own damage; a file with checksums behind its packets (204 bytes) loses them; a file that ends too early next to pictures is not filled up
- MPEG-TS, verify: repaired files next to real video and with a clock of its own, on players other than ffmpeg; `.m2ts` of cameras; recordings of broadcasts
- DTS: bare files are not recognized, only told from MPEG audio
- FLV: ADPCM of Flash and Speex inside of it; the newer form with other codecs (Enhanced RTMP); a codec or a description of AAC that changes on the way
- ADX, verify: files of games (loops, header of version 4, silence at the end that is not in the file); the encoding 2 with four filters is only tested with a made up block, because ffmpeg does not write it. Encryption, the encoding 4 (exponential steps) and AHX are unsupported
- ADX, repair: missing bytes are only seen at the end; a block that begins in the wrong place mostly looks healthy
- G.726: the tags 0x14, 0x40 and 0x64 of WAV, whose order of bits is not known, and AU files; two channels. G.722: the modes of 56 and 48 kbit/s, which no container tells
- WavPack: DSD; correction files (`.wvc`), which make a hybrid file lossless; tracks of Matroska (`A_WAVPACK4`), whose blocks have shorter headers; the MD5 of the original file is not compared. The good start of the last block is not kept when the file ends inside of it. When the damage is in the header of the first block, its good start may be kept with a wrong number of bits (1 of 21 files in `results/DAMAGE.md`). The decoder was never made faster, two thirds of its time go into the entropy coder
- WavPack, verify: hybrid files were only compared for those of the sample collection of ffmpeg and our own ones; files of version 5 with a checksum in every block only for our own ones, because ffmpeg does not write them
- Monkey's Audio: versions before 3.93; the MD5 of the file (all versions from 3.98 on have one) is not compared; the good start of a damaged frame is not kept, although frames last seconds; a single wrong bit is not searched for; frames whose offsets are wrong are not found anew; a file without its start is not recognized; its speed is not in `results/SPEED.md`
- Monkey's Audio, corpus: ffmpeg cannot write it, so `results/FORMATS.md` and `results/DAMAGE.md` have no rows of it; `scripts/monkeys_audio.py` could write the files, but takes seconds for one second of sound
- Monkey's Audio, verify: floating point (written after reading the SDK, no file at hand); real files with 5 or more channels and of more than 4 GiB
- TTA: the authors describe the file and its frames (tausoft.org, `True_Audio_Codec_Format`), but not the adaptive Rice code, the filters and the numbers they start with. These are only known from code under GPL and LGPL, so files are checked by their checksums but not decoded. Repair is missing too: leaving out damaged frames and writing a new seek table
- WMA: the sound; the frames inside of the packets of ASF, which would let `check` find damage in them and MP3 or PCM in ASF be decoded; repair. No free source for the packets or the codecs is known, see [SOURCES.md](SOURCES.md) for the specification that must not be used
- ASF, verify: files with several streams of sound, recordings of broadcasts, a `Header Extension` with more than one description of a stream, populated `Index Placeholder` objects when the description grows
- Musepack: versions 4 to 6; intensity stereo of version 7; repair and `cut`; gain and peaks in the header are not shown, because `Track` has no place for them; the files of version 7 at hand do not promise that decoding can begin anywhere, so a seek in them decodes from the start of the file, for which the levels could be read without making sound
- Musepack, corpus: ffmpeg cannot write it, so `results/FORMATS.md`, `results/DAMAGE.md` and `results/SPEED.md` have no rows of it
- `cut`: WAV with MPEG audio or AC-3, FLV (`containers/flv/writer.rs` could write it) and MPEG-TS; a part that goes from one link of a chained Ogg file into the next one; other tracks, such as pictures; one part out of many files at once
- `cut`: exact ends of FLAC, by writing the frames at the edges anew without compression
- `cut`, Matroska: tags with statistics of the track (`NUMBER_OF_BYTES`, `DURATION`) stay those of the whole file
- `results/CANCEL.md` has no rows of Opus, SBC, Nellymoser, Musepack and WMA
- `analyze`: the gain of a whole album; writing the ReplayGain into tags; sound that was clipped and made quieter afterwards; mono sound in two equal channels
- `analyze`, verify: the guess about a lossy origin was only tried with noise that ffmpeg coded and decoded (MP3, AAC, Vorbis, Opus: found, but not AAC at 256 kbit/s, which keeps all frequencies, nor AC-3, which ends above 20.5 kHz), not with real music; a resampler with a soft filter, such as that of ffmpeg from 44.1 to 48 kHz, leaves no edge that is found

## no_std

- a default feature `std`; without it the crate is `no_std` with `alloc`. The cheap part comes first: most decoders in `src/codecs/`, `bits.rs`, `huffman.rs`, `fft.rs`, `mdct.rs`, `samples/` and `simd/` only use what `core` and `alloc` have as well, under the names of `std`. Demuxers, tags and `check` on bytes in memory can follow, because `Source` is implemented for `&[u8]` and `Vec<u8>`. `FileSource`, `mmap`, functions that take a path, output files, `slow_file.rs` and the threads stay behind `std`
- what stands in the way, to be solved at small cost: `Error` holds an `io::Error` (only with `std`); `LazyLock` for computed tables (a table computed in `const`, or built with the decoder); `Mutex`, `HashMap` and the like in a few files; `sin`, `cos`, `exp`, `log` and `sqrt` do not exist for floats in `core` (optional dependency `libm`, MIT; hashes of decoded sound must stay the same with `std`); `is_x86_feature_detected!` (without `std` only the build for the processor given to the compiler); `default-features = false` for `memchr`, `crc32fast`, `md-5` and `serde`
- `just features` and the CI build it for a target without `std`, such as `thumbv7em-none-eabihf`, otherwise it breaks unnoticed
- verify whether a profile without `alloc` is worth anything, only as a question. First impression: no for the crate as a whole, because packets, tags, errors with text and the state of most decoders are allocated and their sizes come from the file. Thinkable only for single decoders with a fixed upper size that write into a slice of the caller (PCM, ADPCM, MPEG audio)

## Later

- playback, internet radio, encoders

## Needed by czkawka (replacing Symphonia, lofty and rusty-chromaprint)

- tags: czkawka `same_music` still reads title, artist, year, genre, bitrate and length with lofty; switch to `tags::read` and compare bitrate (bits, not kilobits) and the rounding of the length with lofty on `czkawka_core/test_resources/audio`
- fingerprint: czkawka calibrated its limits for `preset_test1` of rusty-chromaprint; with `compare` the part of `base.mp3` in `base_low_quality.mp3` (a different encoding with other content around) is found at difference 0.45, where rusty-chromaprint did not find it below 0.7. Decide whether a part has to be a longer share of the shorter file, and give a ready `Match::total_duration` based verdict like the one czkawka builds by hand
