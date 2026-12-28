# Decisions

## Goals

- Pure-Rust audio library under MIT, broader than Symphonia: demuxing, decoding, integrity checking, repair, tags (read and write), hashing and similarity search. Sister project of imagia (pictures) and widoe (video). Intended first user: czkawka, which today combines symphonia, lofty and rusty-chromaprint.
- Ready-made operations on whole files (is it intact, repair it, what is in it) are first-class, both as one library function and as one command of the `aldio` program. Working on packets is the level for advanced users.
- One crate plus `cli/`, every container, codec and tool behind its own feature. Why: one place to patch, and an application picks what it compiles.
- One release on crates.io, only when every format of `TODO.md` is finished. Why: until then the API may change freely.

## Licensing and sources

- Own code is MIT and written from scratch. No vendored codecs. Small low-level crates (`thiserror`, `memchr`, `crc32fast`, `memmap2` and the like) are allowed.
- The crate is `MIT AND BSD-3-Clause`: own code is MIT, BSD-3-Clause only covers values taken under the exception below; `license` in `Cargo.toml` is the full truth. Text and tables may be copied only from MIT code (or code that may be used under MIT, such as `MIT OR Apache-2.0`) and from CC0 or public domain code, which asks for nothing; each with an entry in `LICENSE_THIRD_PARTY`. Nothing is copied from code under Apache-2.0, BSD, Zlib or ISC alone, with the one exception below.
- Exception, settled by the user: Opus, Speex, Musepack and Monkey's Audio. Tables and constants of libopus and libspeex (xiph.org), libmpcdec (Musepack) and the Monkey's Audio SDK, all under BSD-3-Clause, may be copied, and their code may be read to learn what the descriptions leave out; the code of the decoders stays our own. Why: the values stand nowhere else, and without them there is no sound. BSD-3-Clause goes together with MIT, it only asks to keep its notices, which are in `LICENSE_THIRD_PARTY`. The exception is for these four only.
- Not everything next to these libraries has the same licence: the encoder of Musepack and some of its common files are under LGPL or have no notice, and are not opened. The header of every file is looked at first.
- Sources allowed for learning a format: public specifications (RFC, Xiph, ETSI, ITU) and permissively licensed code. Structure and algorithms are our own, not a port. A format that cannot be written under these rules is left out and noted in `TODO.md`.
- Code under GPL, LGPL or MPL is never read, FFmpeg and Symphonia included, nor pull requests to Symphonia by other people. Built programs are black boxes for comparing results only.
- Nellymoser is written after the decoder of Ruffle (MIT). That one goes back to nelly2pcm and to three files of FFmpeg, whose headers have the terms of the MIT licence and not those of the LGPL, with the same holders. So the whole line is MIT and it stays. Only these headers of FFmpeg were read.
- G.723.1 is left out until somebody needs it. Why: no source that may be used is settled, and the format hardly occurs.
- Other modules the author wrote in PR 635 may be moved here only after checking that nothing in them comes from Symphonia or from another contributor. DTS grew out of somebody else's PR 479: if any of it is left, write it anew from ETSI TS 102 114.
- `docs/SOURCES.md` lists for each codec and container what it was written from, so that the origin can be shown.

## API

- Input is the trait `Source`, a read of N bytes at an offset: memory and memory maps lend data without copying, files go through a small cache. Why: one set of demuxers serves checking, repair, decoding and later network sources.
- Three levels: functions on whole files (`probe`, `check`, `repair`, `decode`, ...), `AudioReader` that hands out blocks of samples, and `Demuxer` with `Decoder` for packets.
- `AudioReader<f32>` is the default, `i16` and `i32` can be asked for, and exact native samples with their real bit depth are always available. Hashes and tests use the native ones.
- The end of a stream is `None`. Chained streams and changing parameters need no reset by the caller. Gapless playback and sample accurate seeking are the default.
- Every error has a kind, an offset and, where known, a time. `Unsupported` is never mixed with `Damaged`.
- A damaged frame does not end reading: silence of the same length takes its place and the problem is recorded; a strict mode stops at the first one.
- No global registry: features select the codecs, an own decoder is added through the trait. Synchronous only, with `Limits`, `Cancel` and progress.

- `Source::read_at` takes `&mut self` and lends the bytes. Why: memory lends itself, a file lends its cache, and nothing needs a lock. Packets therefore borrow from the demuxer and are decoded before the next one is read.
- Files are opened through `FileSource`; the memory map is an explicit choice. Why: a map stops the process when another program shortens the file.
- Native integers are signed and sit in the low bits of an `i32`, channel after channel, whatever the codec stores. Why: one form for all lossless codecs, exact, and without a type for each width.
- Known channels are always handed out in the order of the channel mask of WAV.
- The canonical bytes of native samples, for hashes, are interleaved, little endian and in the fewest whole bytes. Why: the MD5 inside FLAC files is defined that way.
- ADPCM of IMA: the change of a sample is a sum of shifted steps, as recommended by IMA. Why: encoders compute it so; the decoder of ffmpeg for WAV multiplies first and differs from it by about -60 dB.
- ADPCM in the form of QuickTime: a block goes on from the last sample of the one before, whose lowest 7 bits its header leaves out. After a seek they are missing, which moves the sound by less than 0.4 %.
- G.726: the decoder follows the text, not ffmpeg. Why: the test sequences of ITU-T (16384 codes for each of the four rates) stay within one step of mu-law without drifting, while ffmpeg 8 drifts away from the text (35 dB at 16 kbit/s, 5 dB at 40 kbit/s), and libsndfile from both. So it is not part of `just corpus`. The adjustment for a second coding (clause 4.2.8) is left out, because it only serves output in A-law or mu-law.
- G.722: always decoded with all 8 bits of a byte (64 kbit/s), because WAV does not tell the other modes. The output keeps one bit more than the recommendation, as in ffmpeg.
- ADX: a step may take 15 bits. Why: the 13 bits that are often named are not enough for loud clicks, and ffmpeg writes longer ones. So only the highest bit tells damage.
- ADX: loops are not played, the sound goes once from the start to the end.
- Opus: always decoded at 48 kHz. Speech is rounded as in libopus and its sample rate is raised by the same filters. Why: the RFC leaves both open, but pure tones drift apart with any other rounding, and with another filter two of the twelve test vectors fail and high tones do not fit to the transform of the hybrid mode.
- Opus: after a seek decoding starts one second earlier. Why: RFC 7845 asks for 80 ms at least, but a steady tone in the speech part builds on itself, and even 480 ms before a place inside of one the sound was another one. After a second it is the same to the last bit nearly everywhere.
- Opus: where speech and music follow each other without the additional frame that the format has for it, the end of the music fades into the speech, and music after speech begins with its own fade. Why: the RFC leaves it open; libopus invents 5 ms of sound there.
- Converting to fewer bits rounds and does not dither.
- A demuxer hands out whole frames, so that a decoder returns the sound of a packet at once and an error belongs to the right packet.
- Missing sound is found by a jump in the times of packets, or by the length of a packet that cannot be decoded. A file that ends too early is not filled up with silence.
- Silence is limited in total (`Limits::max_silence`), because a few bytes can claim hours.

## Containers

- WAV: when a sample has fewer valid bits than its container, the valid ones are the highest, as the specification says, and the rest is dropped.
- WAV: a size of 0xFFFFFFFF, as programs write it into a pipe, is healthy. A size of 0 in front of sound is a recording that was never finished and counts as a problem of the structure, because most players show such a file as empty. The same holds for RF64, Wave64 and AIFF.
- WAV: a file beyond 4 GiB whose size is the rest of the real one after 32 bits is read to its end and is healthy.
- AIFF: bytes of sound beyond the number of samples in the description are ignored and no damage.
- A WAV file written by the library becomes RF64 when it gets too long. When the length is not known before, room for the longer sizes is left in a `JUNK` chunk.

- FLAC: seeking searches for headers by halving the file and ignores the seek table. Why: it takes a dozen short reads, and works for files whose table is missing or wrong.
- FLAC: what follows the last sample that the stream announces is ignored, unless it is another frame that goes on; more samples than announced are a problem of the structure.
- FLAC: a rate, number of channels or bits that differ from the description of the stream are taken from the frames without a problem, because streams may change them.
- MPEG audio: times count in 1/28 224 000 s. Why: every sample rate divides it, so they stay exact when the rate changes.
- MPEG audio: a file may begin inside of a frame or with zeros, and its first frames may need sound that is not there. That is healthy, because recordings of streams and cut files look so; the sound that is missing becomes silence.
- MPEG audio: the number of frames in an Info or VBRI frame is only believed when the file does not have more bytes than that frame tells. Why: files that were joined announce only their first part. Fewer frames than announced are missing data.
- MPEG audio: checksums count only after a right one was seen, because some encoders write wrong ones. Bits that a granule leaves unused may be anything, and a spectrum that ends too late is healthy when only ones are left, which is how Shine fills granules up.
- MPEG audio: a last frame that is shorter than its header says is damaged only when its sound is not complete.
- MPEG audio is the last format to be tried, and needs three frames that follow each other within the first 8 KiB, because its headers are short enough to appear in other files by chance.
- AAC: bands of noise get random numbers that depend only on the frame, so that a seek gives the same sound as playing through. No two decoders make the same noise, so such files are not compared with ffmpeg.
- AAC: a frame of ADTS keeps its header in the packet, as frames of MPEG audio do. Its checksum is not compared, because it covers only parts of the frame.
- WavPack: hybrid files are decoded to what they hold, which is lossy, and healthy without their correction file. A correction file alone is unsupported.
- WavPack: zeros at the end of all samples are not part of the native samples, as in files with 12 bits, which are stored in 16. ffmpeg gives such samples with the zeros.
- Monkey's Audio: versions before 3.93 are unsupported. Why: they are from before 2001, and their predictors are different ones.
- Monkey's Audio: a frame of 24 bits whose checksum is wrong is decoded a second time as the interim versions computed it, because the version in the header does not tell which program wrote the file.
- Monkey's Audio: the 39 chances of the symbols come from oxideav-ape (MIT), whose notes say that they were extracted from the material of the vendor (BSD-3-Clause). Both notices are kept, see the exception under Licensing and sources.
- HE-AAC: the track tells the sample rate and the channels of the output, not those of the core. The first frames are looked at when a file is opened (up to 128, while eight are enough for AAC-LC), because most files do not say outside of the frames that there is more than the core. At least half of the good frames have to say so, because a damaged frame of AAC-LC may look like it. Silent frames do not count, because a repair writes them.
- HE-AAC: one channel stays one channel unless the stream has the parameters of stereo. ffmpeg always makes two equal ones.
- HE-AAC: parametric stereo is that of the baseline of the standard: 20 bands and no phases; 34 bands are averaged.
- HE-AAC: a description of high frequencies that makes no sense is damage of the frame, unless a frame was lost since the last header: then the description may refer to what is missing. Up to six patches and noise of the level 31 are accepted, because real encoders and the conformance streams use them, although other decoders complain.
- HE-AAC: after a seek 32 frames are decoded in front of the place, because levels are coded as differences between frames. The noise in the high bands is not the same as when the file is played through, because its place in the table depends on all frames before.
- HE-AAC: silent frames of a repair carry a mark in reserved bits, which other decoders skip. Why: the levels in them are guessed, so a next frame that does not fit them is no damage.
- HE-AAC in ADTS: a repair leaves damaged frames at the start out instead of making them silent, because nothing is known yet about the high frequencies, and players such as ffmpeg play a file whose first frame does not tell them with half of the sample rate. When damaged sound is to be removed, one silent frame stays in its place, because the levels of the next frames are differences to those that are gone.
- AAC: elements that do not fit the configuration are accepted when there is room: the low frequencies written as a usual channel, or one channel in a stream with two, which plays on the left as in ffmpeg. Why: such files play everywhere.
- AAC: the configuration 7 has its additional pair between the center and the front, as the standard says. ffmpeg takes it for the side.
- AAC: a frame without any element of sound is damaged, because it has no defined length of silence and encoders write empty channels instead.
- AC-3: the gain that the encoder adds for a smaller range of levels (`dynrng`) is applied, as the standard asks for and as ffmpeg does. The gain for loud surroundings (`compr`) and the level of speech (`dialnorm`) are not, because they depend on the listener. TODO decision: an option to leave the first one out as well.
- AC-3: lines without a value are filled with noise when the frame asks for it. It depends only on the bytes of the frame, so that a seek gives the same sound. Every decoder makes its own noise, so files are compared with the difference between two runs of ffmpeg with different noise, see `results/FORMATS.md`.
- AC-3: channels have the order of WAV, those behind the listener are the side channels in 5.1. Two languages in one stream (mode 1+1) become left and right. Loudspeakers of E-AC-3 that WAV has no name for are left out.
- E-AC-3: only the first program is played, together with the frames that add channels to it.
- AC-3: every frame with a wrong checksum is damaged. Why not wait for a right one, as for MPEG audio: the checksum is not optional, all public streams have it right, and without it a wrong bit in the first frame stays unnoticed.
- AC-3: a bare file plays the 256 samples of delay of the transform, as in ffmpeg, because nothing says that they are there.
- AC-3: the text of the standard is followed where ffmpeg differs: in the hybrid transform of E-AC-3 ffmpeg 8.0 takes for quantizer 4 the vector behind the right one of table E.3.4 (and zeros for the last code), always fills lines without a value with noise, and in single blocks (1 of 6372 in one file) drops the overlap with the block before, which ours keeps.
- Matroska: when a file gets new clusters, damaged sound is only removed or trimmed if the file has nothing but one track of sound. Why: other tracks would lose their place in time, so silence is used there.
- Matroska: a name of the format other than `matroska` and `webm`, or a wrong checksum of the description, is damage, because ffmpeg and others refuse such files. When the checksum of the description is wrong, a tick is taken for a millisecond whatever it says, because nearly all files use that.
- Matroska: a block in front of damage counts as damaged when its cluster is shorter than it tells, because then bytes are missing in it that Vorbis and Opus cannot tell from sound.
- Matroska, MP4 and CAF: when silence of the same number of bytes is enough, a repair moves no byte either, so it cannot make a file worse. Otherwise the tables are written anew: when bytes are missing, when silence does not fit, for FLAC and MPEG audio, and when `Remove` or trimming is asked for.
- MP4 and CAF: packets are searched by decoding, first near the places of the table, then without it, and the way that finds more good packets wins. A place is believed when several packets fit there one behind the other.
- MP4 without `moov`: codec, channels and sample rate are those under which most packets follow each other. What the sound does not tell is guessed: 44.1 kHz for ALAC, 44.1 before 48 kHz for AAC. A reference file replaces the guess. Why not refuse: a file with a wrong pitch shows that the sound is there, and a reference corrects it.
- MP4 without `moov`: the delay of the encoder is only known for ffmpeg and LAME, which write their names into the sound; others play it as silence at the start.
- MP4: new files have the description behind the sound, and of a file with nothing but sound only the packets are kept. HE-AAC is described with its high frequencies, because players otherwise look for them in the first frame, which may be a silent one.
- MP4 whose start is missing: the file is damaged when it ends with a whole `moov` whose table leads behind itself. A whole MP4 behind something else, such as the video in a photo, does not look so and stays unknown.
- PCM and ADPCM in MP4 and CAF: nothing tells where bytes are missing, so the rest is played one after the other.
- MP4: the edit list tells the delay and the length of the sound, `iTunSMPB` only when the list has no delay.
- Ogg: a stream that begins at a later position, as recordings of radio do, starts at the time 0. A stream without a page marked as the last one is healthy for the same reason; a page that is cut off is not.
- Ogg: a page with a wrong checksum is left out as a whole, even when only one of its packets is damaged, because Vorbis has no checksum of its own and would turn damage into noise. Wrong numbers of pages are ignored as long as the packets and positions fit together.
- Ogg: a page that equals one of the 16 before it, with its number and checksum, is there twice. That is damage; the reader and a repair leave it out, and nothing of the sound is lost.
- Ogg: lost sound of Opus is replaced by packets with empty frames, which every decoder conceals. Why: a silent frame of speech cannot be written without an encoder.
- Ogg: when the packets in front of the last page of Opus are lost, they are taken to be as long as the others. Why: the position of the last page only tells how much of its packets is played.
- Ogg: the chains of a file are read when it is opened, so that length and seeking are exact. Only files whose last page belongs to another stream than the first one are walked through for that.
- Ogg: lost packets of Speex are replaced by packets that say that nothing was sent, for the same reason.
- SBC: three frames in a row at the start make a file, behind other bytes sixteen. Why: a recording of Bluetooth holds up to 15 frames in each of its packets and is no file of SBC. A frame with more bits than the specification allows is no frame, although the encoder of ffmpeg writes such ones at high bit rates; its decoder refuses them as well.
- Nellymoser: always one channel, whatever the tag of FLV says. Lines that were not sent have random signs, which only depend on the block, so that a packet sounds the same after a seek. A level that no encoder reaches is damage, because the codec has no checksum.
- DFPWM: only version 1a and one channel, because WAV does not tell the version and ffmpeg writes this one.
- FLV: a time that does not fit between those of its neighbours is not believed, and one or two tags with another codec between good ones are damage, not a change of the codec, which would be unsupported.
- FLV without its header is damaged, not unknown, when four whole tags follow each other within the first 64 KiB, and it is played. When the description of AAC is lost as well, the times of the packets tell the sample rate, and the channels are those under which most packets make sense.
- Matroska without its start is damaged, not unknown, when eight whole blocks follow each other within the first MiB, or at least three up to the end of the file. When the header of a whole file precedes them, as in an archive, the file stays unknown.
- A file whose start is missing is damaged only when something in it could not be there in a whole file behind other bytes, as in an archive, a disk image or a file with bytes in front. A header of a whole file in front of what was found therefore always means unknown. What is asked for:
  - FLAC: three whole frames in a row with rising numbers, or all up to the end, close to the start of the file.
  - Ogg: the first whole page within the first MiB does not begin a stream.
  - WavPack: the first whole block is not the first of its sound.
  - MPEG-TS: the file begins inside of a packet. When it begins with a whole packet it is intact, because recordings begin anywhere, and when the first whole packet holds a table it stays unknown.
  - WAV and AIFF: the last chunk is one of tags; CAF: the last chunk is the table of packets; ADX: the mark of the end behind blocks. The start must not be anywhere in the file.
  - Without such a last chunk nothing is left but samples, which look like any other data, so WAV, RF64, Wave64, AIFF and CAF with PCM or ADPCM stay unknown.
  - MPEG audio, ADTS and AC-3, bare or out of a WAV file: every frame is a possible start, so the rest is intact.
- MPEG audio of layer I and of the free format is only believed when eight frames can be decoded, or when the file begins and ends with them. Why: PCM, tables and pictures often look like a few of their headers and were called damaged.
- Pictures in boxes of MP4 (AVIF, HEIC) are unsupported and not MP4 without its sound.
- Matroska without a description of its tracks: a repair takes the codec from the packets of FLAC, MPEG audio, AC-3 and E-AC-3, tries the usual descriptions of AAC, and believes Opus when the lengths in its packets fit the times. Other tracks, such as pictures, are left out, because nothing could play them. The time of a cluster whose start is lost is counted back from the next one.
- ASF: the packets of the file are handed out as they are, with all streams in them. Why: no codec inside of them can be decoded, and their length already shows when a part of the file is missing. Damage inside of a packet stays unnoticed.
- ASF: the size of the whole file in the description is not compared with the real one. Why: programs that change tags often leave the old size there.
- Musepack: the length is that of the file, without the delay of 481 samples that a decoder adds, so times begin at -481. Files of version 7 without an exact length have all samples of their frames behind the delay. ffmpeg plays the delay and whole frames, and not the frame behind the last counted one of version 7, which holds the end of the sound.
- Musepack: noise in place of bands is as loud and spread like that of libmpcdec, but its random numbers depend only on the place in the file, so that a seek gives the same sound. ffmpeg uses other numbers than libmpcdec too, and its noise is 4.5 dB louder. The test compares the loudness with the one that the levels tell, and all other sound with ffmpeg.
- Musepack, version 8: when 16 of 32 bands are middle and side, their choice is read as 30 plain bits, because libmpcdec and ffmpeg do so, although the rule would give a shorter code.
- Musepack: neither version has a checksum of the sound. A frame or packet is damaged when it does not end where its length says or a number is out of range. In six real files that showed 16 wrong bytes in a row in 38 to 80 percent of the places (8 percent in one of near silence), and a single wrong bit in 5 to 45 percent; the rest is played as it is.
- Musepack, version 7: a damaged frame becomes silent and leaves the levels as they were, because the ones behind it count from them.
- Musepack: when a length between frames or packets is wrong, nothing tells where the next one begins, so the rest counts as missing.
- FLV with pictures: damaged sound is never removed, only made silent, as in Matroska.
- MPEG-TS: the times of the units only count behind damage, rounded to whole frames and up to one minute. Why: joined files and broadcasts set their clock anew, and a healthy file must not get silence from that.
- MPEG-TS: a jump of the counter behind repeated tables is no damage by itself, because joined files look the same; it becomes one when the times of the units show that whole frames are missing.
- MPEG-TS: a repair writes all units of the sound anew, and never removes sound next to other streams.
- Matroska: the length of a track is the rounded one that the file tells, because the exact one is only known after all blocks were seen.
- Matroska: when only the checksum of a cluster is wrong, a repair corrects it, as it does with the MD5 of FLAC. Nothing tells where the sound differs.
- Matroska: the delay of the encoder (`CodecDelay`) is cut off for every codec, as RFC 9559 says. ffmpeg does so only for Opus and plays the delay of MP3 and AAC.
- Tags of other formats around the sound (ID3 and APE at a FLAC or WAV file) are healthy.

## Command line

- Exit codes: 0 good, 1 damaged, 2 unsupported, 3 anything else, such as a file that cannot be read, 130 stopped by Ctrl+C. With several files the lowest one above 0 wins. For `repair` a file is good when no damage is left in the new one.
- `repair` writes `name.repaired.ext` next to the file and overwrites older results only with `--force`.
- `decode` and `cut` never overwrite a file without `--force`, and never their input.

## Stopping

- Every operation of the library can be stopped from another thread through `Cancel`, which can share the stop flag of the application (`Cancel::from_flag`), and returns the error `Cancelled` within 50 ms, whatever the size of the file (measured with files of 800 MB and more). Why: czkawka scans thousands of files, and its user must not wait for a large one to be finished.
- This holds for opening and probing, decoding, checking, all stages of a repair, cutting, hashes, reading and writing tags, computing, comparing and indexing fingerprints. Reads and writes of the operating system cannot be interrupted, and a sleeping or busy disk holds up a single one for seconds. Both are therefore left to a thread of their own, for which nobody has to wait after a stop. Only opening a file, and the reads of a `SeekSource`, have no such thread.
- A cancelled operation never gives a verdict about the file. It leaves the original as it was and no temporary or half written file behind. When the disk is too busy to remove such a file within 15 ms, a thread finishes that right after the return.
- Tags of up to 16 MiB that fit are written into the file itself, and once that has begun it is finished. Why: a stop in the middle would damage the file. The system may bring them to the disk after the return of a stopped operation, which then reports success.
- `Cancel::from_fn` asks a function of the application, such as one that looks at a deadline.
- Progress is counted in bytes of the file, in stages (opening, reading, mending, writing, verifying). Why stages: how much work a repair has is only known after the check, so one number for all of it would jump.
- Tags: texts of more than 4 MiB and more than 65536 items are not read. Why: no real file has them, and turning a hundred megabytes into text cannot be stopped in time.
- The command line stops at Ctrl+C (crate `ctrlc`, also for SIGTERM) like any other user of the library and exits with 130; a second Ctrl+C does not wait. Why the crate: a handler of signals needs `unsafe`. `decode` writes into a new file that replaces an older one only when it is complete.

## Check and repair

- The verdict is intact, damaged or unsupported, with offset and time of every problem. A healthy file reported as damaged is the worst possible error. A damaged tag is its own kind of problem, not damaged sound.
- A damaged tag alone leaves the verdict intact; it is listed as a problem.
- The verdict is unsupported when any track could not be checked and no damage was found. Why: a file is only called intact when all of it was seen.
- An empty file and one that starts with 512 zeros are damaged, although their format is unknown. Why: aborted copies and failing disks leave such files.
- A wrong MD5 in a FLAC file whose frames are all right is damage of the sound, as in other decoders.
- Repair never encodes again and never overwrites the original; the result is checked. Frames that cannot be saved are replaced by silence of the same length (default), removed or kept, as the user chooses; separately a damaged start or end can be trimmed. The report says what was done where.
- A wrong bit that a checksum locates is put right instead of making its frame silent. In Ogg and Matroska also a whole wrong byte, but only in parts of up to 16 KiB; in elements of Matroska beyond 1 MiB nothing. Why the limits: any other damage looks like one wrong bit or byte by chance in up to one of 1000 cases (one of 500 for a wrong bit in the longest elements). FLAC has shorter checksums, so there the MD5 of the whole sound has to confirm it. In WavPack it is the checksum of the samples.
- A repair does not fill up a file that ends too early, and does not believe a number of a frame that asks for more silence than `Limits::max_silence`.
- FLAC: a wrong MD5 without any other damage is replaced by the right one. Why: nothing tells where the sound differs, and without this every player goes on complaining.
- FLAC and WavPack: a repair searches a file whose start is lost for its first whole frame. Frames of FLAC in Ogg without its first pages are taken out into a bare FLAC file, because even broken pages hold whole ones. Ogg with Opus gets new headers with two channels, whatever it had, because a decoder makes both of one, while the other way round loses sound. Vorbis cannot be read without its headers.
- Lossy codecs: a frame with a wrong checksum becomes silent although ffmpeg often plays it nearly right, so a repair may leave up to three points less in `results/DAMAGE.md` than the damaged file had. Why: a wrong bit may also be a loud noise, and nothing tells which of both it is. Frames are only 3 to 50 ms long, `Keep` keeps them.
- WavPack: of a damaged packet a repair keeps the good start as a shorter packet and makes the rest silent; `Remove` removes only the rest. Why: packets are up to half a second long, and a repair must not leave less good sound than the damaged file had. Where the damage is, no checksum tells, but behind a wrong bit the numbers grow without an end, so everything up to some hundred samples in front of that is kept. A little noise may stay. When nothing grows, the whole packet stays and is reported as kept. The reader makes the whole packet silent, because it has no silence for a part of one.
- WavPack: a repair that changes the sound, and every cut, turns the headers of the original file and the MD5 of its sound into padding. Why: they describe another sound, and the reference program would restore a file with a wrong header.
- Monkey's Audio: a damaged frame becomes silent as a whole, although it may last many seconds, because it has a single checksum. When no frame has enough bytes for the length in the header, that length is not believed and damaged frames are left out instead.
- Monkey's Audio: the header and the end of the original WAV file are kept only when the length of the sound stays, otherwise and in every cut the flag is set that lets players make a new header.
- MPEG audio: a damaged frame only gets an empty description, so that it is silent while the sound that later frames keep in it stays. Where frames are lost, silent ones take their place, and following ones that would begin in the lost ones become silent as well. Lossy sound fades into the silence instead of being cut, so the new file is not equal to what the reader plays there.
- MPEG audio: a repair always writes the numbers of the Info frame anew; one of the form VBRI becomes one of the form Xing, because its table cannot be kept.
- M4A without `moov` is part of the first release, optionally with a reference file of the same device.

## Cut

- A cut copies packets and never encodes. It always contains the wanted part, and `Cut` tells in samples what the new file plays, and how many samples at its start may differ from the original (`unsettled`). Why: a codec with packets cannot begin anywhere, and a silent deviation would be worse than a told one.
- Where the container can tell that a part of its packets is not to be played, the cut is exact and the packets that the decoder needs in front are kept, hidden. Some players ignore that: ffmpeg respects it at the start of MP4 and at both ends of MP3 and Opus, but not at the end of MP4, not in CAF, not at the start of Vorbis, and in Matroska only for Opus. Such players play up to a few packets more. Why anyway: the files are right by their specifications, and nothing is lost.
- FLAC, WavPack, Monkey's Audio, AAC in ADTS, AC-3 and layers I and II have no such field, so whole frames are copied. Those of Monkey's Audio last from 1.6 to 27 seconds.
- ADPCM of QuickTime never settles, because its blocks begin with rounded samples; the whole part counts as `unsettled`.
- Tags and covers are kept. What names places of the old sound is left out: seek tables, chapters, cue sheets, other tracks.
- Missing sound inside of the part is an error, because most containers cannot tell of a gap; a repair fills it. Damage inside of packets is copied as it is. Why: packets are not decoded, so a cut of an hour takes as long as copying it.

## Tags

- Full reading and writing: ID3v1, ID3v2, APEv2, Vorbis Comment, MP4, RIFF INFO, AIFF, Matroska, Musepack and ASF (the last one without decoding). Common fields plus raw values, pictures only on request.
- Written in place only when the new tag fits into existing padding, otherwise through a temporary file that replaces the original at the end. Fields that are not understood are kept as they are. Tests verify that the hash of the coded sound does not change.
- CAF: several values of a field are joined with commas, as the format asks for, but not taken apart again. Why: names such as "Earth, Wind & Fire" have commas too. Pictures have no place in it.
- Matroska: tags without a level count as those of the song, although the format says that they mean the album. Why: ffmpeg writes all tags that way. Only a list whose level is written and stands for an album gives `TITLE`, `ARTIST` and `PART_NUMBER` the meaning of the album, and changes go to the list that the file has for them.
- Matroska: the title in the description of the segment is removed when the title is changed, and the new one goes to the tags. Why: there is no room for a longer one without moving the whole file, and two different titles would be worse.
- Matroska: pictures are attached files, which WebM does not have, so they are left out there.
- TODO decision: whether new tags of Matroska should be written with levels, as the format asks for. ffmpeg shows both titles under one name then, so the simple form is written now.
- ASF: the first value of a field goes to the place where all programs look for it, further ones into the list for several values (`Metadata Library`), as do values of more than 64 KiB. Attributes that belong to a single stream tell how it was coded; they are not shown as tags and never removed. A file with a signature is not changed, and one with an index that may count from the start of the file only when the new tags fit into the free room.
- ASF: the names of the objects (GUIDs) and what their fields mean come from music-metadata, which is under MIT. Its notes name a draft of the IETF, pages about the format, the specification of Microsoft, and for the GUIDs also a file of FFmpeg. They are kept, because they are bare identifiers that every file of the format has to contain.
- An edit goes into every tag that a file has, so that players agree whichever they read. A new one is only made when there is none: ID3v2.4 for MPEG audio, ADTS, AC-3, WAV and AIFF, APEv2 at the end for WavPack, TTA, Musepack and Monkey's Audio, whose first bytes are the signature that players look for. Why ID3 in WAV: the list INFO has no room for most fields.
- ID3v2 keeps its version. Several values are only written in version 2.4, in older ones they are joined with `/` as the specification says, and never split when read.
- A tag with damage is not edited unless everything is to be cleared, because what stands behind the damage would be lost.
- A number and its total are two fields everywhere, whatever the tag does.

## Hashes and similarity

- Three hashes: coded sound without tags, decoded PCM, acoustic fingerprint.
- The first two are MD5. Why: FLAC files carry the MD5 of their samples and ffmpeg can print the same one, and nobody attacks a search for duplicates. TODO decision: whether a faster hash is worth a second kind of result.
- Fingerprints and hashes can be stored with serde (feature `serde`, off by default), a fingerprint as a bare list of numbers. Why: czkawka keeps them between runs, and other types are results to look at and not to keep.
- The fingerprint follows Chromaprint (only its MIT files may be read, the resampler is our own); single differing bits against `fpcalc` are acceptable. The search has its own index, so that not every pair is compared, and reports matching parts and their shift.
- Only the algorithm that Chromaprint uses by default is there, over the whole sound unless a length is asked for. Why: AcoustID knows only this one.
- A word that a file repeats more than 32 times, or that more than 2000 places in an index have, is not used for finding shifts. Why: silence and held tones would make every file similar to every other one.

## Analysis

- Loudness follows ITU-R BS.1770-4 with the gates and windows of EBU R 128 (Tech 3341 and 3342), and ReplayGain 2.0 is counted from it to -18 LUFS. Why: ffmpeg, players and broadcasters agree on it; the older ReplayGain with its own filter is gone from new programs.
- The filters are given for 48 kHz only. For other rates they are changed so that they bend at the same frequency, not resampled. Why: it is exact enough (0.2 LU at 8 kHz, less than 0.1 from 44.1 kHz on) and costs nothing. Below 4 kHz there is no loudness.
- Channels without known places all count the same, two channels at the back count as surround only when there are none at the sides.
- Clipping is at least three samples in a row at the largest value. Why: one or two happen in loud music that is not clipped.
- A lossy origin is only a suspicion with the frequency that led to it, never a part of the verdict of `check`. Why: old recordings and synthesizers end early, too, and no such file is damaged.

## Safety and speed

- `unsafe` only in `simd/` and for memory maps, forbidden by lints elsewhere. Hand written SIMD only after a benchmark shows a clear gain, always with a plain counterpart and a test comparing both, behind the feature `simd`.
- Inner loops that gain from it are compiled twice, the second time for AVX2 and BMI2, and the choice is made while running. Why: AAC, Vorbis and FLAC get 10 to 45 % faster, and few users build for their own processor. Only shuffles and arithmetic of the transform are written with instructions of the processor, because the compiler does not find them; everything else is the same safe code.
- Both builds give the same samples, bit for bit. That is why multiplication and addition are not fused (FMA), although the processors could: hashes of decoded sound must not depend on the processor.
- TODO decision: `simd` is one of the default features. An application that wants no `unsafe` at all has to leave it out, as well as `mmap`.
- Order of work for a codec: correct, measured, then optimised. Target: not slower than Symphonia for every codec both have. Symphonia is only a dependency of `bench/`, which is outside of the workspace and never published, and only used through its public interface; its code is not read, not even to find out why it is faster.
- One file is read by one thread by default, because scanning a collection runs many files side by side.
- Input is hostile: no panic, no endless loop, no unbounded allocation.

## Tests

- `cargo test` uses short synthetic samples committed with expected results and starts no external program. `just corpus` generates the large corpus with ffmpeg and writes `docs/results/FORMATS.md`; `just damage` measures check and repair on seeded damage; `just fuzz` runs cargo-fuzz.
- Real files (samples.ffmpeg.org, FATE, conformance vectors) stay in `tmp/`, never in the repository.
- Lossless codecs must match bit for bit, lossy ones reach an SNR of at least 40 dB against the reference decoder, and pass the conformance test of the standard where there is one.

## Later, not in the first release

- Playback, internet radio, encoders. Writers of containers must not depend on `repair`, and transforms and tables are to be shared, so that encoders fit in later.
