# TODO

Everything here belongs to the first release unless marked otherwise. The areas are listed in the order of work. A format is finished when it has a demuxer, decoder, check, repair, tags, hashes, samples, corpus cases and a fuzz target.

## Verify with other files and programs

All of this passes the tests and agrees with ffmpeg where it reads the format; what is missing are files or programs that were not at hand.

- PCM of Blu-ray: 20 bits, 192 kHz and the three channels with one behind the listener were never seen in a real file, only stereo with 16 bits was
- `overview` of long FLV, MPEG-TS and program streams: compare files of 800 MB with video and films of DVDs with `probe`; the share of the sound that has to fit the times of a program stream (`LEAST_SHARE`) is a guess
- `overview` of AVI: old programs that count bytes with a size of 1 for MP3
- Matroska compressed with zlib: a file of `mkvmerge --compression 0:zlib`
- ID3v2.4: the order of length and group in frames that have both (only their sum counts)
- gain of an album: compare with `loudgain -a`; gains in the header of Musepack: with `mpcgain` or foobar2000
- WavPack in Matroska: the order of more than two channels, files of version 5 with checksums
- MLP: discs of DVD-Audio, whose groups of channels (`ARRANGEMENTS`) are from memory except for those that ffmpeg writes and 5.1 of real discs; a TrueHD stream with loudspeakers above the sides
- mSBC: a real recording of Bluetooth, the four second bytes of its header are from memory; a file whose two reserved bytes are not zero is not recognized; lost frames were only tried in a unit test
- `cut` of FLV: MP3 whose first frames borrow from missing ones; a part that is a single packet of Speex or AAC is refused
- program streams: real `.vob` with several titles, whose times start anew, discs whose PCM starts in the middle of a group
- AVI: files of capture programs with a wrong size of `RIFF`, real files with video, the format tags 0x1600 and 0x1610 of AAC (from memory, ffmpeg does not know the second one), HE-AAC when cut
- DVD-Audio: PCM with 20 bits, and with 176.4 or 192 kHz, was never seen in a real file; the lowest bits of 24 were only compared with those of films, because ffmpeg does not read PCM of these discs; the number of two bytes in front of MLP, which `cut` leaves 0; new files on players
- the old form of FLAC in Ogg: a real old file, one without comments
- FLV: several tracks in one tag were only read from bytes made by hand; their names, which newer programs may write into the notes, are not read
- AAC with two languages and no list of channels (broadcasts of Japan): only one real file, whose second language is a steady tone
- ADPCM of Flash in FLV with gaps between its times: silence is put into them, ffmpeg puts none; which one is right was not looked at
- AAC in LATM: version 1 of the description
- AU: old files of Sun whose size counts the header
- chapters of MP4: texts without a letter count as gaps, edit lists of the track are not looked at; whether iTunes and Books show the track of text that is written
- FLAC in CAF: files of Apple; ffmpeg writes senseless lengths, which are replaced by those of the frames
- `COMT` of AIFF: comments that belong to a mark are shown and removed like all others
- `earlier_clipping`: the rule was only tried with made up tones, never with real music
- Opus in MPEG-TS: seeking and stopping are not tested
- Opus in MP4: files whose tables are lost (`salvage/ruler.rs`), fragments
- Musepack: play a cut and a repaired file with `mpcdec`
- FLAC cut at any sample: `flac -t`
- MP3, `cut`: in parts of 6 of 48 real files ffmpeg plays the first 5 to 95 ms (245 to 4164 samples) differently than in the whole file, longer than `unsettled` tells, while audia plays all behind `unsettled` right; probably its decoder leaves out more when the first hidden frames borrow from missing ones, not proven. More hidden frames are only possible up to the 4095 samples that the description can name
- mixing down: the factors of ITU-R BS.775 are from memory
- `bext` and `iXML`: a file of a real recorder; cue sheets of real programs
- tags in programs: movements in iTunes or Music (MP4), a cue sheet with `FILE "image.wav"` in APE tags and foobar2000, the list of Wave64 in Sound Forge and Reaper, `IXML_VERSION` and `bext` in front of the sound in editors, names of songs in AVI with an unused chunk of two pieces, APE tags behind DTS
- cut and repaired files in players: DVD players with program streams (also PCM), Opus in MPEG-TS whose first 50 packets are hidden, the table for seeking in Musepack 8
- repair of films in program streams without their start, whose new file begins with the rest of a frame; files whose first whole pack has a system header are not recognized without their start
- AVI without its start: tables of more than 4 MiB at the end (films of about two hours) are not found
- AAC in LATM in WAV: only a sample of our own
- AC-3 with gains for a smaller range of levels: ffmpeg writes none, so no sample shows what `full_range` changes
- `ReaderOptions::conceal`: only tried with tones, never listened to with real music
- seeking by `Cues` in a film of some GB, compared with playing through
- streams: a real radio station with titles (`source/radio.rs`) and with chained Ogg, a broadcast in MP4 whose first time is far from zero, MP4 fragments with several tracks of sound
- `just cancel` with sound packed for a digital output in WAV and with old QuickTime, which have no large files there yet
- repair of a cut MLP file of 700 MB: one run of `just cancel mlp` had 121 ms between two looks at the flag at its very end, repeated runs 2 and 43 ms on the same file; probably the disk when the new file is finished, not proven

## Foundation

- FLAC: right times after a seek in a file whose sample rate changes
- WAV and Wave64: other codecs than PCM, ADPCM, MPEG audio, AC-3, DTS, GSM 06.10 and AAC in ADTS or LATM (AAC in ADIF); LATM from a `StreamSource`, and in builds without `mpegts`
- MPEG-TS: AAC in packets of MPEG-4 Systems, whose tables call it LATM, is unsupported
- WAV with sound packed for a digital output (IEC 61937): TrueHD and DTS-HD are recognized but not read; words of 24 bits, the other order of bytes, and the same bursts in AIFF, CAF, FLAC, AVI or a bare file (`.spdif`) are taken for PCM or not recognized; SMPTE ST 337 gives some kinds of sound other numbers. A `repair` leaves damaged headers of frames of MPEG audio, AAC and DTS as they are. A source that only goes forward is refused. The number 6 (MPEG-2 with extension) and 12 and 13 (longer frames of DTS) were never seen in a file
- WAV with bare frames of DTS under the tag of PCM, as copies of discs of music have them (mostly in words of 14 bits): recognized, with the length of the PCM, but unsupported; the same in AIFF, FLAC and other files is taken for PCM. `cut` treats them as the PCM that they claim to be, so the first and the last frame of a part may be cut
- GSM 06.10 in bare files: bytes that are missing near the start of a file keep it from being recognized, and when a file is played, gaps that together have the length of whole frames are not looked for (`repair` does)
- AIFF: other codecs than PCM, `ima4` and GSM 06.10
- AIFF, CAF and QuickTime: ADPCM whose channels do not have the order of WAV is read with unknown channels; PCM in MP4 with the box `chnl` of ISO/IEC 23003-5 as well
- MPEG audio, ADTS and AC-3: when more than one byte of the first header is wrong, the first frame looks like the end of one that began before the file, which is healthy; the sound gets shorter by a frame
- ADTS, repair: the number of frames in unreadable bytes is guessed from the length of the frames around them, which is right in 60 to 90 % of the cases for 1000 bytes; what follows is otherwise at a wrong time. Encoders that tell how full the buffer is (`adts_buffer_fullness`; ffmpeg does not) would tell more
- CAF without its start, repair: the table of packets at the end would give back Opus and ALAC, nothing uses it yet
- WAV with MPEG audio: the chunk `fact` is not used and stays as it was in a repaired file, ffmpeg cuts the sound where it ends; programs disagree whether it counts the delay of the encoder
- speed without the feature `simd` or on processors without AVX2: AAC reaches about 0.9 of the speed of Symphonia, Vorbis is as fast, and MPEG audio and Musepack are 3 to 7 percent slower than they were before their filters were written for vectors of any length; nothing was measured on ARM
- speed next to ffmpeg (`results/SPEED.md`): Opus reaches 0.9 of it for music and 0.7 for speech (SILK), AC-3 0.75 (reading the values of lines takes a third of the time, `codecs/ac3/lines.rs`), ADX 0.5, G.722 0.6, and PCM that is not of 16 bits about half
- speed of HE-AAC: the levels (`adjust` in `codecs/aac/sbr/high.rs`) and parametric stereo do not use `simd::dispatch!` yet
- other codecs than PCM in WAV, and in ADX the bytes with several sensible values (encoding, sample rate, low bytes of the length): a wrong byte in the headers is reported at most, but not repaired, see `results/DAMAGE.md`
- stopping: opening a file on a sleeping disk can take longer than 50 ms, and `audia decode` writes its file without a thread of its own (`slow_file.rs`), so there a busy disk holds up the writes as well
- stopping: packets of up to 64 MiB, which only a hostile file has, are decoded without a look at the flag
- progress: it stands still at the end of a change of tags while the system brings the new file to the disk

## Common formats

- MPEG audio, verify: files of real encoders (FhG, Xing, iTunes, old LAME) with odd Info frames; real files whose ID3v2 tag tells a wrong size, so far only made up ones were read
- Ogg: links that follow each other with the same number of their streams are only told apart when one begins in the last 128 KiB of the file
- Ogg: the old form of FLAC in Ogg, whose first packet is `fLaC`: files whose sound begins in the page where the headers end are not read
- Ogg with Vorbis, repair: a file whose tables are lost as well keeps nothing without a reference; the sample rate is a guess when only the tables survive, although the floors in them tell which band the encoder left out
- WAV without its header, repair: the number of channels is wrong in about one of 16 files cut at their start (upsampled sound, two channels that are nearly equal, four channels), 32 bits that only hold 16 are taken for two channels of 16, and the sample rate never comes from the samples; other codecs than PCM and AIFF, AU, CAF, RIFX and Wave64 without their header are not looked at
- Ogg, repair: files with several streams (video, several tracks); a page of headers with more than one wrong byte makes a link unreadable, even when only the comments or the cover in it are hit; whole frames of FLAC in a damaged first page of sound are lost (a file of which nothing but that page has sound is only read by `repair`, which searches for them)
- Vorbis, verify: floor 0 (written from the specification, no encoder of today uses it); residue 0
- AAC: frames of 960 samples and the types SSR and LTP are unsupported, and channels that are coupled as sound in HE-AAC. The streams with `sf` in their names of ISO/IEC 14496-26 test the first. The window under which the prediction of LTP is taken from earlier sound in blocks that begin or end short ones is not settled
- AAC, verify: checksums of ADTS; the checksum of the high frequencies of HE-AAC is skipped
- HE-AAC v2: the differences of phase and the 34 fine bands that the unrestricted form of parametric stereo adds (waveforms `al_sbr_ps_04_ur` and `al_sbr_ps_06_ur`). The filters that split the lowest bands for it are only a table of the standard, and no code under MIT with them was found
- HE-AAC, repair: when several frames are lost, or the levels changed much in the lost one, the levels that the next frames build on are only guessed, and other decoders may complain about them until they are told anew. The high frequencies of these frames could be described anew. The files of `results/DAMAGE.md` have random levels and make this look worse than it is: of 260 damaged real files ffmpeg complains about 12 after a repair, mostly about a single frame
- MP3, repair: a file that lost pieces at several places only tells the sum, which is shared out evenly; the table for seeking in the Info frame could tell more
- HE-AAC, verify: why `al_sbr_ps_03` equals the unrestricted waveform, but not the one of the baseline (14 dB); one of the back channels in `al_sbr_cm_48_5` (rms 1.4e-3) and one in `al_sbr_cm_96_5` (6.5e-5) differ from the waveforms of ISO, the first one agrees with ffmpeg; `iTunSMPB` in files of iTunes, whose numbers may count samples of the core or of the output; the types ER (`aac_he` of DAB and DRM) are unsupported
- MP4 and CAF, repair: Vorbis and other codecs without a `Ruler` when tables are wrong; video next to sound in fragments; video in a file without `moov` (only sound is searched, and only until a million places were tried); a wrong number in a table that still leads to good sound is not noticed
- ADPCM, repair: missing bytes are only filled up in WAV and Wave64 with IMA of 4 bits or that of Microsoft, and only at one place; whole blocks not in quiet sound, where the step always has its least size, and not when the encoder begins every block with a step of its own.
- MP4, verify: a file of a phone without `moov`, with and without a reference
- QuickTime with MP3 whose table counts samples: a repair is refused when frames go on in other chunks, and a source that only goes forward is refused; MACE (`MAC3`, `MAC6`) is found but not decoded
- QuickTime with a packed description (`cmov`): changing tags is refused, and a repair of a file that also lost bytes in front of the description does not find it and guesses
- MP4 and QuickTime: when the chunks of a track have several descriptions, a repair that needs new tables is refused (damaged packets are still made silent), and so is a cut across a change. `decode` cannot write such sound into one WAV; `--mix mono` puts it into one form, and `--raw` changes its form without a word
- MP4: times of AAC in groups (960 ticks for some packets, then once 1408 or 1472) are evened out only in the table of `moov` and when the time unit gives a frame a whole number of ticks; in fragments and with other units `cut` copies them as packets of uneven length, and a seek into a group puts silence behind it
- MP4: of an edit list with several pieces that do not go on from each other only the start is respected
- MP4, verify: files of iTunes, phones and other encoders than ffmpeg
- tags: longer ones in Wave64 leave no room for later changes; links of a chained Ogg behind the first one, Ogg whose headers are mixed with another stream
- tags: a list INFO that does not fit into the unused room of an AVI of several parts (more than 1 or 2 GB)
- tags: the block of FLAC with a cue sheet is read as chapters, but new chapters are written as `CHAPTER001` beside it, and only removing all of them removes the block; chapters of MP4 with fragments are not written as a track of text, and every change of chapters in MP4 leaves the old texts (some kilobytes) in the file
- tags, verify: files of iTunes, MusicBrainz Picard, Mp3tag and foobar2000
- fingerprints, verify: `compare` with covers, live versions and other masters of the same song; `fpcalc` itself, compared so far with Chromaprint inside of ffmpeg
- fingerprints: tempo and pitch changes are not found; a copy that was made much louder and brighter until it clips has no equal words left by which its place is found (1 of 32 with more bass and treble in `results/SIMILAR.md`)

## Replacing Symphonia

- CAF: repair of files whose first chunks are damaged or missing; Opus without its table of packets, because nothing tells where a packet ends
- ADPCM, verify: files of Windows and of Apple programs, in which the coefficients or the size of the blocks differ
- CAF, verify: AAC, which ffmpeg does not write into it; files of Apple programs
- Opus: a frame that is empty inside of a good packet becomes silent at once, also with `ReaderOptions::conceal`, which only knows about lost packets; copies of lost packets (LBRR) are only played with that option, not by `repair`
- Opus, verify: channel mapping families 2, 3 and 255 with real files; only headers and mixing have unit tests
- Matroska: seeking in a long film with Vorbis, or with packets of different lengths, walks over all blocks up to the place, because only equal ones can be placed by `Cues`
- Matroska, tags: those that belong to one of several tracks, to an edition or to a chapter are kept but not shown; longer tags are refused when the segment cannot be walked through to its end (clusters of unknown size, damage) and when the table at the start has no free room behind it
- Matroska, repair: a file without the description of its tracks loses Vorbis, PCM and ALAC, and pictures (a reference file could tell them, as for MP4); Opus with more than two channels is not recognized there; the last cluster keeps a wrong time, because no next one tells better; a table with several places in one cluster only leads to the cluster
- Matroska, verify: files of mkvmerge, OBS and browsers (lacing, cut off starts of packets, unknown sizes), AAC without a configuration

- parts written from knowledge (see [SOURCES.md](SOURCES.md)): compare them with the documents that are free to read, Vorbis and Ogg of Xiph, RFC 3533, 8794 and 9559, the documents of id3.org, CAF and QuickTime of Apple

## API for other applications

Wishes that come up again and again in the titles of issues of Symphonia, not needed by czkawka.

- `StreamSource`: MP4 with its description at the end and Opus or AAC in LATM inside of MPEG-TS are refused, as are DTS and bare files of all other formats that need their end
- `Track::label`: the language in FLV
- `AudioReader`: a fast seek to the start of a packet that returns the place it reached, for moving through long files; measure first in which formats the exact one is too slow
- speed: `samples::Resampler` takes about 0.4 s for 120 s of stereo from 44.1 to 48 kHz. Going through `simd::dispatch!` with 32 products at once saves 10 to 25 % of it, but `simd` is only built for some codecs, so its parts have to be separated first

## Beyond Symphonia

- DVD-Audio (`.aob`): PCM with more than two channels, whose second group may have other bits and another sample rate, and PCM that changes its format between two songs are unsupported
- MPEG program streams (`.mpg`, `.vob`): PCM with 20 and 24 bits and more than two channels (ffmpeg groups its samples in another way than the usual description), AAC (only recognized when a packet begins with a frame), other streams than the first one in builds without `std`; `repair` next to pictures or other sound puts silence of the same length into damaged frames of the first stream and leaves out broken packets, but the frames that lose a part with them and those with a wrong header stay as they are; where whole frames are lost with the packets, only MPEG audio of layers I and II, AC-3 and PCM of films get silence in the new file, not layer III, AAC, TrueHD, DTS and PCM of DVD-Audio, and nothing is noticed when a stream misses whole packets without any other trace of damage in between; two halves of frames of MPEG audio, which has no checksum, may pass as one, so that the sound behind them is one frame late (`framed/told.rs`); bytes between two good frames that took no time become a whole silent frame and make the file longer by it, or stay when they lie inside of one packet; when the first stream loses its first packets, another stream becomes the first track; in PCM that lost whole packets, what follows may be off by a few samples when only some packets of the file have times, and packets that do not hold whole groups of 24 bits are only put right as well as the times allow
- FLV with AAC, repair: when several tags are lost, foreign bytes stand between others and packets behind them are damaged as well, the repaired file plays 1024 samples more or less than the damaged one, once 12288 more (found by fuzzing, five files of 0.07 to 0.4 s). Which of the two lengths is right is not settled: the reader and the repair may count what lies between two tags differently
- AVI with MP3 whose first frame is a description of the whole sound (Xing, as Nandub leaves it) and that is cut off: `repair` corrects the length in the description only when that frame has a chunk of its own, and the length of the stream in the header not when its units have no size
- `.act` of voice recorders, a header of WAV with zeros up to byte 512 and another codec behind them, is taken for WAV that is cut off
- AVI: AAC in ADIF below the format tag 0x1610, packets that are missing without a trace in a file without its index, the start of the sound in `strh`; other streams of sound than the first one are played and checked, but builds without `std` do not know them; `repair` of a damaged frame that lies in two chunks when there are several streams of sound, of files of more than 4 GiB, and silence for lost chunks when there are several streams of sound or at the end of the file; when the index is gone, nothing tells how much sound is missing (the times of the pictures around it could)
- E-AC-3: enhanced coupling (clause E.2.5) is unsupported, no encoder that uses it was found; the correction in front of transients (clause E.2.7) is read but not applied; only the first program of a stream with several is played
- AC-3: the low rates of the versions 9 and 10, which ETSI TS 102 366 does not describe; when an odd number of bytes is missing in a file with swapped bytes, everything behind it is lost
- AC-3, verify: E-AC-3 with half of the usual sample rates and with frames of 2 or 3 blocks; two languages in one stream (mode 1+1); delta bit allocation. No files with them were at hand, only our own silent frames
- AC-3, repair: when bytes are missing in a bare file, the number of lost frames is only guessed from the bytes, so what follows moves in time (65 % right after 1000 to 5000 missing bytes, see `results/DAMAGE.md`); the first two blocks of a frame, which have a checksum of their own, are kept, but not in the first frame of a container, and where the tables of MP4, CAF, Matroska or FLV are written anew the report calls the whole frame silent; when a file is played with `ReaderOptions::conceal`, the whole frame is concealed
- DTS: ETSI TS 102 114 describes the whole core except for two tables which it leaves out for their size: D.10.1 (the 4096 vectors of the prediction) and D.10.2 (the 1024 vectors for high frequencies). Nearly every frame of the public streams that were probed uses at least one of them, so without a free source of the tables only length, structure and hashes can be written
- TrueHD and MLP: in MPEG-TS (stream type 0x83, mixed with AC-3) they are still unsupported; damaged packets in MP4 (`mlpa`) stay as they are when a file is repaired; the objects of Atmos are left out; the noise of a table that streams with more than two channels may ask for is left out until its 256 values have a free source or a rule; the check of the whole sound that every new start holds is not looked at, because joined streams break it; a repair leaves it as it was behind its silent units, and 0 in them, which makes ffmpeg warn and play on (the rule: every sample of 24 bits is shifted left by the number of its channel, modulo 8, all are combined by XOR, and then the four bytes of the result); Matroska without its start is only recognized when one of the first 32 packets begins anew, which films only do every 128; when a part of a program with several substreams for fewer channels is wanted, there is no choice
- Speex, verify: real files of other programs than ffmpeg (old versions of `speexenc`, recordings of Flash with several frames in a tag); messages between the frames other than stereo are only tested with made up packets
- SBC: the numbers in the headers that Bluetooth puts in front of mSBC only correct the number of frames lost in damage; a jump between two frames that follow each other is not reported, and a repaired frame gets the number of another one. The checksum only covers the header and the levels, so wrong bits in the samples stay unnoticed; a damaged header of the last frame is taken for foreign bytes, which shortens the sound by one frame
- DFPWM: two channels, whose order of bits is not known, and bare files, which nothing tells from other data
- MPEG-TS: other streams of sound than the first one are played and checked, but builds without `std` do not know them, and `repair` mends only the first one; Opus whose descriptor names other channels than the usual ones; a stream that only goes forward needs its tables in the first 8 MiB; it keeps the sound in front of the first tables only as far as `StreamSource` still has it
- MPEG-TS, PCM of broadcasts and studios (SMPTE ST 302): the loudspeakers of more than two channels are not told and stay unknown; coded sound inside of it (Dolby E, AC-3 and others in bursts of SMPTE ST 337) makes the whole stream unsupported, also when only one of its pairs of channels has it, and when such a stream is the first one, a second one with PCM is not played; `repair` and `cut` write the four bits that AES3 sends along with every sample anew, which loses emphasis, time codes and the number of the first channel; a recording of a real broadcast was never seen
- MPEG-TS put together from files of different kinds: only the first tables count. Sound of another codec under the same number is told as damage at the end, sound under another number is left out without a word; `Unsupported` would be right for both, and `Packet::new_track` better
- MPEG-TS with headers of RTP: other numbers of packets behind a header than seven, headers with extensions, a file that begins between two headers
- MPEG-TS, repair: the packets of other streams are copied with their own damage; a file with checksums behind its packets (204 bytes) loses them; a file that ends too early next to pictures is not filled up
- MPEG-TS, verify: repaired files next to real video and with a clock of its own, on players other than ffmpeg; `.m2ts` of cameras; recordings of broadcasts
- DTS: `.dtshd` has no tags, `repair` and `cut`, which would have to change the numbers in its other chunks; DTS-HD without a core (DTS Express), files with 14 bits in a word (discs of music, also inside of WAV), silent frames, without which `repair` can only leave damaged ones out; how long a termination frame is was read from the standard, no file with one was at hand
- FLV: builds without `std` do not know other tracks than the first one, and `repair` mends only the first one; `repair` and `cut` of files whose track shares its tags with others; the length of its long files without counting; a codec or a description of AAC that changes on the way
- ADX, verify: files of games (loops, header of version 4, silence at the end that is not in the file); the encoding 2 with four filters is only tested with a made up block, because ffmpeg does not write it. Encryption, the encoding 4 (exponential steps) and AHX are unsupported
- ADX, repair: missing bytes are only seen at the end; a block that begins in the wrong place mostly looks healthy
- G.726: the tags 0x14, 0x40 and 0x64 of WAV, whose order of bits is not known; two channels. G.722: the modes of 56 and 48 kbit/s, which no container tells
- WavPack: DSD; correction files (`.wvc`), which make a hybrid file lossless; the MD5 of the original file is not compared. Of a last block that is cut off, the good start is only kept for one or two channels, and not when low bits of the samples stand in a part of their own (24 bits and floating point). When the damage is in the header of the first block, its good start may be kept with a wrong number of bits (1 of 21 files in `results/DAMAGE.md`). The decoder was never made faster, two thirds of its time go into the entropy coder
- WavPack, verify: hybrid files were only compared for those of the sample collection of ffmpeg and our own ones; files of version 5 with a checksum in every block only for our own ones, because ffmpeg does not write them
- Monkey's Audio: versions before 3.93; the good start of a damaged frame is not kept, although frames last seconds; a single wrong bit is not searched for; a frame whose offset is wrong is lost, although it begins where the numbers of the one before it end; a file without its start is not recognized; its speed is not in `results/SPEED.md`
- Monkey's Audio, corpus: ffmpeg cannot write it, so `results/FORMATS.md` and `results/DAMAGE.md` have no rows of it; `scripts/monkeys_audio.py` could write the files, but takes seconds for one second of sound
- Monkey's Audio, verify: floating point (written after reading the SDK, no file at hand); real files with 5 or more channels and of more than 4 GiB
- TTA: the authors describe the file and its frames (tausoft.org, `True_Audio_Codec_Format`), but not the adaptive Rice code, the filters and the numbers they start with. These are only known from code under GPL and LGPL, so files are checked by their checksums but not decoded. For the same reason a repair cannot put silence in the place of a damaged frame
- WMA: the sound; the frames inside of the packets of ASF, which would let `check` find damage in them and MP3 or PCM in ASF be decoded; repair. No free source for the packets or the codecs is known, see [SOURCES.md](SOURCES.md) for the specification that must not be used
- ASF, verify: files with several streams of sound, recordings of broadcasts, a `Header Extension` with more than one description of a stream, populated `Index Placeholder` objects when the description grows
- Musepack: versions 4 to 6; intensity stereo of version 7; a file of version 8 whose header has no place for gains only gets them as tags; the files of version 7 at hand do not promise that decoding can begin anywhere, so a seek in them reads all frames from the start of the file, without making sound of them
- Musepack, corpus: ffmpeg cannot write it, so `results/FORMATS.md` and `results/DAMAGE.md` have no rows of it; `scripts/musepack.py` could write the files
- `cut`: a part of a chained Ogg file that goes over links with another codec, sample rate or number of channels; other tracks, such as pictures; one part out of many files at once; `cut` into something else than a file keeps chapters inside of tags with their old times
- `analyze`, verify: the guess about a lossy origin was only tried with noise that ffmpeg coded and decoded (MP3, AAC, Vorbis, Opus: found, but not AAC at 256 kbit/s, which keeps all frequencies, nor AC-3, which ends above 20.5 kHz), not with real music; a resampler with a soft filter, such as that of ffmpeg from 44.1 to 48 kHz, leaves no edge that is found

## no_std

- `tags`, `repair` and `cut` need `std`. Tags could be read from bytes in memory, and `repair` and `cut` could write into memory, if `Output`, `slow_file.rs` and the splices of tags did not use `std::io`
- processors without atomic operations that compare and swap, such as `thumbv6m-none-eabi`, cannot build it, because `Cancel` is an `Arc`
- verify: nothing was run on a processor without an operating system, only built for `thumbv7em-none-eabihf` and `aarch64-unknown-none`; memory and stack that a decoder needs were not measured
- verify whether a profile without `alloc` is worth anything, only as a question. First impression: no for the crate as a whole, because packets, tags, errors with text and the state of most decoders are allocated and their sizes come from the file. Thinkable only for single decoders with a fixed upper size that write into a slice of the caller (PCM, ADPCM, MPEG audio)

## Later

- MXF, the files of cameras and studios: only its sound (PCM and A-law first). SMPTE ST 377-1 (structure), ST 379-1 (container), ST 381-4 (AAC), ST 382 (PCM) and ST 388 (A-law) are free to download from [the library of SMPTE](https://pub.smpte.org/doc/); ffmpeg writes it only next to pictures
- playback, internet radio, encoders
- DSD: DST, the compressed form of DSDIFF (no free description); real files of other programs
- AMR-NB, AMR-WB (old recordings of phones) and LC3 (Bluetooth LE Audio): settle first whether the tables of 3GPP and ETSI may be used
- an interface for C, when the API no longer changes
