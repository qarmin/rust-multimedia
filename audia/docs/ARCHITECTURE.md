# Architecture

Two crates of the workspace: `audia` (library) and `audia-cli` (`cli/`, binary `audia`), which does all printing.

## Data flow

1. A `Source` lends bytes at an offset.
2. `containers::open` recognizes the container by its first bytes (`ContainerFormat::detect`) and returns a `Demuxer`, which describes the `Track`s and hands out `Packet`s that borrow from the source.
3. `codecs::open` returns the `Decoder` of a track, which turns each packet into native samples in an `AudioBuffer`.
4. `AudioReader` joins them: it trims, fills gaps, seeks, collects problems and converts samples.
5. The functions of `whole.rs` (`probe`, `decode`) work on whole files on top of that.
6. `overview` joins `probe` and `tags::read` for lists of songs. It opens the file through `Input::with_estimate`, which lets a demuxer estimate a length that it would otherwise count (`Input::may_estimate`). Such a demuxer is only good for its description, so nothing else may use it.

`Control` goes through all layers: `Limits` against hostile sizes, a `Cancel` flag, and an optional `Progress` callback.

## Stopping and progress

- `Input` looks at the flag before every read and `Output` before every write, both in pieces of at most `PIECE_BYTES` (256 KiB). Loops without reads look every 2^14 steps (`Cancel::check_step`), copies in memory go through `Cancel::copy`. A new loop whose length comes from the file needs one of these.
- Sorting cannot be stopped, so the fingerprints use a radix sort and counts of their own.
- With a slow disk the system holds a program for seconds inside of one small write. `FileSource` therefore lets a thread of its own read (`source/patient.rs`), which also reads ahead, and new files are written by another one (`SlowFile`); whoever waits for them looks at the flag every 5 ms. The threads come from `threads.rs`, which keeps them for some seconds, because starting one takes longer than reading a short file. A source learns whom to ask through `Source::set_cancel`, which `Input` calls. The same holds for bringing a file to the disk and for removing one (`wait_for`, `remove`).
- Giving back hundreds of megabytes of memory or of a deleted file takes a while as well: `drop_elsewhere` does it in another thread. A file that is removed is kept open until then.
- `Cancel::from_fn` asks a function instead of a flag. Tests and `bench/src/bin/cancel.rs` use it to count the looks and to measure the time between them, which is the worst delay for a stop at any moment.
- Every `Step` of the progress has a `Stage` and counts bytes of the file. `Control::part` turns the steps of a pass into those of a part of a stage that never go back, for repairs that read a file several times.

## Source

One method, `read_at(offset, len) -> &[u8]`, that takes `&mut self` and lends its result. Memory and `MappedFile` lend their own bytes, `SeekSource` and `FileSource` lend a window of 64 KiB that grows for longer reads. The result is short only at the end of the source. Demuxers hold the source inside an `Input` (`input.rs`), which polls `Cancel` on every read and turns a short read into a `Truncated` error with the place.

A caller must bound `len` before a read: `Limits::max_packet_bytes` for packets. `SeekSource` never allocates more than the file has left.

`StreamSource` only goes forward and has the size `u64::MAX` until it reached its end. `Input` notices the end at the first short read (`Input::is_endless`, `learn_size`), and the few demuxers that work with such a source (`ContainerFormat::reads_forward`) ask it again before they trust their own idea of the end; `open_input` refuses all other formats. Ogg opens only the first link then and adds the others when their first pages come (`add_link`). Matroska never uses its table of times then, and looks only a few megabytes ahead or back behind damage (`STREAM_REACH`). `mpeg_ts/live.rs` puts the sound of MPEG-TS together while it is read, as a source without a known end for the demuxer of its codec. `mp4/flow.rs` reads the boxes of MP4 up to the sound, and every later fragment when the samples before it are used up. `flv/live.rs` adds the packets of a few tags at a time to the list that `listed.rs` reads. `RadioReader` stands in front of it for stations that send texts between the bytes of the sound.

## Errors and problems

`Error` is one boxed struct with a kind, a message, an offset and a time; codecs fill in the offset, `AudioReader` adds the time. `Error::is_damage` separates damage from everything that says nothing about the file (`Unsupported`, `Io`, `LimitExceeded`, `Cancelled`).

A `Problem` is damage that was passed over. `Problems` keeps the first thousand and counts the rest, so that a file full of garbage cannot fill the memory.

## Demuxer

- `next_packet` may be called again after an error of damage and goes on behind it. Every call makes progress, so reading until `None` always ends.
- `Packet::offset` is the place of the data in the source; decoders count the offsets of their errors from it.
- `Track::label` holds what the file says to choose among several tracks (language, title, default); only the demuxers of Matroska and MP4 fill it in, that of MPEG-TS with the language and that of AVI with the language (`strh`) and the title (`strn`), all others leave `TrackLabel::NONE`.
- `Packet::time` is the time of the first decoded sample before trimming, in ticks of `Track::time_base`. The first sample to be played has the time 0, so the delay of an encoder is negative. The demuxer has to make times relative to the start.
- `Packet::trim` marks samples at both ends that are not to be played: the padding at the end of a file, and delay or padding inside of chained streams.
- A jump forward in time tells the reader that sound is missing.
- `Packet::new_track` replaces the description of the track from that packet on (chained streams, changed parameters); its times are in the new time base and continue the old ones.
- Damage of the structure that does not stop reading, such as a wrong size, goes into `take_problems`.
- `seek` goes to a packet at or before a time; the packet after it must have a time.

## Decoder

One packet in, its samples out: a demuxer always hands out whole frames, so there is no draining at the end. For codecs whose packets overlap, the first packet gives no samples. After an error the decoder must accept the next packet. `preroll` tells how much has to be decoded before a place until the output is exact there; the reader seeks that much earlier and drops it. It hands packets that end in front of the wanted place to `prepare`, where a decoder may leave out what nobody hears; only that of Musepack 7 does so. `check`, and `repair` wherever it only asks whether a packet is good, hand packets to `verify` instead: the decoders of MPEG audio, AAC, AC-3, Vorbis, Opus and Musepack then read a packet to its end but leave out the transforms and filters, because no damage shows there. `tests/suite/verify.rs` compares the errors of both ways.

## Samples

`AudioBuffer` holds the native samples of one packet, channel after channel: signed integers in the low bits of `i32` with their real number of bits, `f32` or `f64`. It is reused from packet to packet. `trim` only moves the ends. `write_bytes` gives the canonical form for hashes: interleaved, little endian, integers in the fewest whole bytes, which is also what the MD5 in FLAC files covers. Known channels are in the order of the channel mask of WAV, whatever the codec does.

The trait `Sample` converts to `f32`, `i16` and `i32`, interleaved. `mix.rs` makes fewer channels, `resample.rs` another sample rate, and `conceal.rs` lets the sound go on through short gaps.

## AudioReader

`reader/timeline.rs` lines up the time of each packet with the sound already handed out and says how much silence is missing in front of it, and how much of it is to be dropped because of trimming or a seek. All of the logic about time is there, with tests of its own. A packet that cannot be decoded becomes silence of its duration. Jumps back, and jumps that would need more silence than `Limits::max_silence` allows, are taken for wrong times and ignored. How much the times of a container may waver without a gap tells `ContainerFormat::wavering`. With `ReaderOptions::keep_delay` nothing is trimmed and the time of the first packet becomes the position 0. `reader/rates.rs` stands behind all of that and behind the mixing: it pushes blocks through a `Resampler`, begins a new one when rate or channels change, and lets a seek start half a filter earlier. Between the mixing and the new rate, the `Concealer` replaces silence that stands for lost sound when `ReaderOptions::conceal` asks for it. Then the silence of a lost packet is also postponed (`Postponed` in `reader/block.rs`) until `Decoder::recover` has looked for a copy in the next one.

## Check

`check.rs` (feature `check`) reads all packets of the file once and decodes those of every track, without the timeline of `AudioReader`: a demuxer has to report missing sound itself. `Findings::add` is the one place that sorts errors into damage and lack of support. When nothing else is wrong, the MD5 that some lossless codecs carry (`codecs::stored_md5`) is compared as well, and `Demuxer::verify_whole` reads the file again for a checksum of all of it (`ape/whole.rs`). Damaged tags are found by reading them (`tags::damage_of`) and are listed as problems of their own kind. The command line checks several files at the same time, one thread for each. `check/length.rs` compares the times of the packets with the length in the header (`Demuxer::stated_length`).

## Repair

`repair/mod.rs` (feature `repair`) checks the source, writes a new file with the module of its container and checks that again. A module only decides what happens to damaged sound; whatever writes a file lies next to the demuxer (`flac/writer.rs`, `resize.rs`), so that it can be used without a repair. `Output` (`output.rs`) is the place that is written to, `SeekSource` reads it again.

- Before anything else, `mend/` looks for single wrong bits and bytes. A CRC of 32 bits (pages of Ogg, elements of Matroska) tells which one is wrong, because every place gives another difference. The CRC of 16 bits of a FLAC frame leaves several places, and the MD5 of the whole sound decides, also for FLAC in MP4, FLV and Matroska without checksums, whose tables tell where the damaged frame is. The CRC of 16 bits that LAME writes over all of the music of an MP3 is compared only when a frame is broken, and what lies between the good frames around it holds at most one bit that explains the difference; a check of the whole file decides. The sum in a block of WavPack leaves a few bits, and the checksum of its samples decides. The headers of ADX, AU, and PCM in WAV, RF64, Wave64 and AIFF have no checksum, but names, sizes and the description of the sound have to fit together, so every value of every byte is tried until they do (`headers/`). The rest of the repair reads the file through `Mended`, which replaces the wrong bytes; when nothing else is wrong, the new file is the one that there was before the damage.
- WAV and its relatives, AIFF, ADX, AU, DSF, DSDIFF: when a size is wrong, the file is copied up to its last whole block and gets the right ones. Damaged blocks of ADPCM are made silent as in MP4. Bytes that are missing inside of ADPCM in WAV are filled up with silent blocks (`repair/gap.rs`): `containers/wav/gap.rs` finds the place by the starts of the blocks or, for whole blocks, by the size of the step, which goes on from one block to the next (`codecs/adpcm/steps.rs`). Frames of MPEG audio, AC-3 and AAC in WAV are repaired by the module of their codec (`repair/framed.rs`), and the sizes follow. Sound packed for a digital output first gets its bursts back to their regular distance (`Packed::regular`), then the lost first words of bursts (`Packed::lost_starts`), and at last damaged frames become silent where they lie (`in_place.rs`, which reads the result of each step through the `Source` of `in_place/patches.rs`).
- WAV without its header (`repair/headless/`): `wav/remains.rs` finds the description, the chunk with the sound and those behind it wherever they are. Without them `headless/pcm.rs` reads windows of the file in every form and from every byte and takes the one in which samples follow from those in front of them; `headless/channels.rs` then predicts each channel with weights from one half of a window, tried in the other half, for one to eight channels. The end of the sound tells which channel comes first.
- FLAC: good frames are copied byte by byte. Damaged and missing ones are collected in a `Run` until the next good frame, because only then is it known whether they are at an end that is to be trimmed, and because its header is the model for silent ones. Frames whose place changes get a new number and new checksums (`codecs/flac/rewrite.rs`); a checksum that was wrong stays wrong. The seek table leads to the same times as before. With silence, which is the default, the new file always sounds exactly as the reader plays the damaged one, which `tests/suite/hostile.rs` checks for every damaged sample.
- MPEG audio: as for FLAC, frames are copied and a `Run` collects damaged ones. `Rebuilder::kept` counts the bytes of sound since the last loss; a frame that reaches further back is made silent. `gaps.rs` goes over the headers first: when the Info frame tells how many frames there were, the gaps are filled with as many as are missing. In WAV the size of the sound tells how many bytes are gone (`Input::missing_bytes`), for AC-3 as well, and they are added to the gaps that do not hold whole frames. Otherwise the length of a gap is only guessed from its bytes. `codecs/mpeg/rewrite.rs` changes frames, `mpeg/writer.rs` writes them and completes the Info frame at the end.
- AAC in ADTS: good frames are copied, silent ones without any band are written by `codecs/aac/rewrite.rs`. The first frame of the new file gets the list of the channels when only it had one.
- AC-3 and E-AC-3: as for AAC in ADTS, with silent frames of `codecs/ac3/rewrite.rs`, which keep the description of the last good packet and its length. Both share `run.rs`. `repair/bare.rs` does it for every format whose silent frames can be made from the last good one, SBC and TrueHD as well. Of TrueHD the units in front of the damage are kept (`codecs/truehd/rewrite.rs`), and silent ones begin anew, so that they fit anywhere.
- WavPack: good packets are copied and get a new place in time when it changes, silent ones are written by `codecs/wavpack/rewrite.rs` with the channels of the last good one. `codecs/wavpack/good_part.rs` makes a shorter packet of the good start of a damaged one, with the same coded sound and a new checksum. `wavpack/writer.rs` puts the length into the first packet at the end.
- Monkey's Audio: good frames are copied, silent ones are written by `codecs/ape/rewrite.rs`. `ape/writer.rs` turns the words of all frames to their new places, leaves room for the table of offsets and writes it, the header and the MD5 at the end.
- FLV: good tags are copied, silent packets of `filler.rs` take the place of damaged and lost ones. `flv/writer.rs` corrects the length, the size and the places of pictures in the notes (`onMetaData`).
- MPEG-TS: the sound is repaired by the module of its codec, which writes into a `TsWriter` (`mpeg_ts/writer.rs`) as if it were a bare file. That one puts the frames into new units with times and a clock, between the packets of the other streams, which are copied from where the old file had them at that time.
- Ogg: the pages of headers are copied, good packets go into new pages (`ogg/writer.rs`) that end where the old ones did. A `Timing` of its own counts the positions of the new file. Gaps are filled with silent packets of Vorbis (`codecs/vorbis/rewrite.rs`), whose sizes of blocks have to add up to the missing time, with silent frames of FLAC, which are renumbered as in bare FLAC, with packets of Opus whose frames are empty, or with packets of Speex that say that nothing was sent (`codecs/speex/head.rs`). The MD5 and length of FLAC are cleared, because the end of the file is not known when its first page is written.
- Matroska, MP4 and CAF when that is enough (`in_place.rs`, silent packets from `silencer.rs`): a damaged packet of AAC, AC-3, ALAC or ADPCM is overwritten by a silent one of the same number of bytes, so that no table changes. Of AC-3 the first two blocks stay when their own checksum is right. Only bytes inside of the sound are touched, because wrong tables may lead anywhere. In Matroska the checksums of clusters are computed anew (`matroska/checksums.rs`). AVI whose chunks are all whole is mended in the same way, and otherwise its chunks are copied out of a `Source` that has the silent packets in it already (`Patched`). There this also works for MPEG audio, of which only the description of a frame is emptied, because later frames may need its other bytes. Chunks that are gone are found by comparing those that are left with the index at the end, or with those of the parts of a long file (`avi/lost.rs`): the reader puts silence there, as a `Piece` without bytes for PCM and ADPCM and by the told times for frames, and a repair writes silent chunks. When the frames of MPEG audio, AC-3 or ADTS go on from chunk to chunk, as most old programs wrote them, the sound is repaired like a bare file instead, and `avi/refill.rs` fills the chunks with it anew; the header then counts bytes, which tells the time of every place (`ToldTime::for_frame`).
- Matroska otherwise (`repair/matroska.rs`): the walk of the demuxer (`MatroskaDemuxer::step`) goes over the old file once. Whole blocks are copied with all that belongs to them, those of pictures as well, and only their time field changes. Damaged packets wait for the next good one, whose time tells how much silence is needed. A block is only judged when it is known what follows it, because missing bytes show there. The packet behind silence is decoded a second time, as a player of the new file hears it. `matroska/writer.rs` puts blocks into new clusters and writes the header, the length, the table of elements and the one for seeking. When the start of the file or the description of the tracks is lost, `matroska/headless/` looks at the first packets of every track, guesses the codec and puts a new start in front of what is left, which is then repaired like any other file.
- MP4 and CAF with wrong or lost tables (`salvage/`): `mp4/remains.rs` and `caf/remains.rs` read what is left of the description. `Locator` follows the table and, where packets do not fit, looks for the distance by which the rest was moved, or walks from packet to packet without a table. Packets of a fragment without its description are expected with 0 bytes, as many as the times of its neighbours leave room for; `Ruler` finds the end of a packet by decoding it. `guess.rs` tries descriptions when none is left. `settle` then decodes all packets in their new order, and `Filler` (`repair/filler.rs`, shared with Matroska and FLV) makes silent ones for the lost and damaged. `mp4/writer.rs` copies `moov` with new tables (`mp4/listing.rs`) or makes a new one.

## Cut

`cut/` (feature `cut`) copies a part of a file into a new one. `select.rs` is the same for all files of packets: it seeks, picks the packets of one track that contain the part, and those in front of it that the decoder needs, as far as the new file can hide them. A `Sink` for each container tells what can be hidden and writes the packets with the writers that repairs use; afterwards the finished `Part` tells what the tables have to say. PCM is cut inside of packets.

- FLAC (`flac.rs`, `frames.rs`): frames get new numbers, and the length and the MD5 of the new sound are written at the end, for which it is decoded once.
- WavPack (`wavpack.rs`): whole packets with a new place in time.
- Monkey's Audio (`ape.rs`): whole frames, with a header that makes players generate the one of the WAV file.
- MPEG audio (`mpeg.rs`): `MpegWriter::with_gapless` makes an Info frame when there is none that can tell what is not to be played. It cannot name fewer than 529 samples at the start, so a silent frame is put in front when fewer are to be hidden. Frames whose sound begins in lost ones become silent; `unsettled` counts them.
- Ogg (`ogg.rs`): Opus gets a new pre-skip, Vorbis and Speex a first page whose position is smaller than the length of its packets. The last page ends where the part ends.
- MP4 (`mp4.rs`) gets an edit list, CAF (`caf.rs`) a new table of packets, Matroska (`matroska.rs`) a `CodecDelay` and a `DiscardPadding`.
- FLV (`flv.rs`): whole packets in new tags whose times begin at 0. The notes are kept, with a new length, unless they also describe pictures. Files whose track shares its tags with others (`flv/tracks.rs`) are only read. Opus gets a new pre-skip in its copied description, FLAC one without totals (`FlvWriter::replace_config`).
- Albums (`songs.rs`, with the feature `tags`): songs are made out of chapters, `add_performers` gives them the artists of a cue sheet, and each one goes through `cut_file` and `tags::write_file`.
- MPEG-TS (`mpeg_ts.rs`): the sound is cut by the module for bare files of its codec. `TsWriter::with_one` puts it into packets and repeats two tables (`containers/mpeg_ts/tables.rs`), which name nothing but the sound.
- MPEG program streams (`mpeg_ps.rs`): cut in the same way as MPEG-TS, both with any of their tracks (`stream_beside` in `containers/several.rs`); `mpeg_ps/music.rs` has the fields of DVD-Audio, by which its PCM and MLP are told from the PCM of films; `PsWriter` (`containers/mpeg_ps/writer.rs`) fills packs of 2048 bytes with the frames, whose times begin at half a second. PCM has no frames and gets its packs from `PcmStream` (`containers/mpeg_ps/chosen.rs`). `repair/mpeg_ps.rs` uses both when silence in place is not enough and there is nothing but sound, and copies the whole packets of all other files (`Repairable`). The frames that were lost with broken packets there become silent ones (`repair/ps_silence.rs`), whose packs `mpeg_ps/filling.rs` puts between the copied ones. `mpeg_ps/pcm_filling.rs` does the same for the gaps in PCM. Lost PCM is found by the times of later packets (`pcm_gaps.rs`), whose silence is a `Piece` without bytes in the file, so that it is there for every reader.
- WAV and its relatives, AIFF, ADX, AU, DSF, DSDIFF: `resize.rs` copies whole blocks, or takes new sound, and corrects all sizes. Frames of MPEG audio, AC-3 and AAC in WAV are cut by the module for bare files (`framed.rs`), and packed ones as whole bursts (`packed.rs`).

## Tags

`tags/` (feature `tags`) has one module for each kind of tag, which parses it, keeps what it does not understand and writes it again. All of them implement `TagStore`: take a field away, add one, list them. `keys.rs` is the only place that knows how the kinds call a field, `store.rs` applies a `TagEdit` and joins numbers with their totals. `tags/files/` knows where the tags of a container are. An edit gives `Splice`s, bytes that take the place of others; when all of them have the length of what they replace, or only those at the very end have not, and at most 16 MiB change, `write_file` writes them into the file, otherwise a new file replaces it. The contents of a tag are `Shared` parts of what was read, and what is written consists of `Parts` (`tags/data.rs`), so that large pictures are not copied. In MP4 the offsets of the sound are moved along, also those in fragments and in the table at the end (`fragments.rs`), in Ogg the pages behind the headers get new numbers when the headers need more pages. The gains in the header of Musepack are only shown (`tags/musepack.rs`). In ASF all tags are inside of the first object, whose free room takes up changes; other objects are kept byte for byte at their places. In Matroska the clusters never move: tags and attached files that do not fit go to the end of the segment, their old place becomes free room, and the table at the start (`SeekHead`) gets the new place. When the table gets too long for its own room, the descriptions behind it move into the next free room.

## Fingerprints

`fingerprint/` (feature `fingerprint`): `resample.rs` makes one channel at 11025 Hz, `mod.rs` takes the energies of twelve notes from an FFT for every eighth of a second and mixes neighbours, `classifiers.rs` compares areas of that image and gives a word of 32 bits for each moment. `code.rs` is the short text of Chromaprint. `compare.rs` finds shifts at which many words agree in their upper 20 bits, then looks along each shift for parts where few bits differ. `relation.rs` makes a verdict of the parts. `index.rs` does the first step for many files at once with one table of words and the places where they are. For very long files it collects the shifts of a few files at a time, so that they do not take gigabytes. `examples/similar_files.rs` uses all of it on many threads.

## Analysis

`analyze/` (feature `analyze`): an `Analyzer` takes blocks of any size and hands each channel to `loudness.rs` (power of every 20 ms behind the filters of BS.1770) and `peak.rs` (the wave at three places between two samples, left out where it cannot exceed the peak so far), and whole frames to `levels.rs` (clipping and silence), `tops.rs` (clipping of sound that was made quieter) and `spectrum.rs` (mean energies of all windows, in which an edge is searched at the end). When the rate or the channels change, everything but the collected results starts anew. `analyze` feeds it from an `AudioReader`. An `Analysis` keeps the powers of its tenths of a second, from which `Album` (`album.rs`) gets the loudness of several files; `replay_gain.rs` makes a `TagEdit` of both.

## Containers

### WAV, RF64, Wave64, AIFF, ADX and AU

Their sound is one piece of blocks of the same size. `riff.rs` reads chunk headers, with a size of 32 bits or, for Wave64, 64 bits, and tolerates a missing padding byte. `adx.rs` and `au.rs` read one fixed header; `wav/reader.rs` and `aiff/mod.rs` walk over the chunks. All of them describe the file as a `BlockFile` (`blocks.rs`), from which a `BlockDemuxer` cuts PCM into packets of 4096 samples; blocks of ADPCM and other codecs are handed out one by one. The chunk `fact` tells where the sound ends inside of the last block of ADPCM. A `BlockFile` also lists every number in the headers that depends on the length (`SizeField`), so that `resize.rs` can correct them all for a repair or a cut without knowing the format. `bytes_of_sound` decides for all of them what a missing, unknown or wrong size means. `wav/writer.rs` writes PCM.

`wav/bursts/` looks for sound in PCM of 16 bits that is packed for a digital output (`Packed::find`), walks from burst to burst and hands what they hold to `pieces.rs` like the packets of MPEG-TS. The words have the other order of bytes, so everything behind the search reads through `swapped.rs`, in which all places stay the same, also when the words behind a loss begin at odd places. `wav/bare_dts.rs` only recognizes frames of DTS that stand in PCM without bursts.

`wavpack/` and `tta.rs` walk over the whole file once, note the place of every packet and what is damaged between them, and hand the list to `listed.rs`, which reads the packets and seeks. Nothing decodes TTA, so a healthy file is `Unsupported`, a broken one `Damaged`; `repair` (`repair/tta.rs`) keeps the frames whose checksums are right and leaves the others out, and when the table of their sizes is wrong it finds the end of a frame by its checksum. `musepack/stream.rs` lists the packets of version 8 for `repair` and `cut`, also behind damage: a place counts as the next packet when another one follows it, and the length of the whole stream tells how many are missing in the gaps. `codecs/musepack/rewrite.rs` writes silent packets and cuts the last one behind the frames that are needed. `musepack/seek_table.rs` writes the places of the packets into the new file. For version 7 `musepack/stream7.rs` gives frames from any bit on and writes them behind each other, `codecs/musepack/rewrite7.rs` tells whether bits are a whole frame and writes the levels of a frame out when they count from one that is left out. A packet of WavPack is all blocks for the same time; the checksum of a block is compared by the decoder, so that a damaged packet keeps its length, and only that of a block without sound by the demuxer. `flv/` does the same for FLV, whose codecs are decoded: `walk.rs` goes over all tags and behind damage searches for the next one that is followed by its own size, which also tells whether a tag with a wrong header is whole. A file whose header is lost is recognized by four such tags in a row, and `guess.rs` tries descriptions of AAC when the one of the file is gone. For `overview`, `estimate.rs` of `flv/` and of `mpeg_ts/` only looks at both ends of a long file and some places in between.

`asf/` is not decoded either. ASF has packets of a fixed size with pieces of all streams, so a packet of the demuxer is one of the file and not a frame of the codec, and its time is only spread evenly. `asf/objects.rs` holds the names of the objects, which the tags use too. Musepack is read while it goes on, without a list: `sv7.rs` follows the lengths between the frames, which begin at any bit of words that are turned around, `sv8.rs` the packets. A packet of version 7 is one frame with its length in front, turned to begin at a whole byte; one of version 8 holds up to 16384 frames.

`mpeg_ts/layout.rs` tells what lies between the packets of MPEG-TS (times of arrival, checksums, headers of RTP), and `step` in `mpeg_ts/mod.rs` leaves it out. `mpeg_ts/mod.rs` finds the first stream of sound of MPEG-TS, by the tables or, for private data that they do not explain, by its first bytes (`private.rs`), and lists where its bytes are. When packets that may be sound come before the tables, the walk starts anew with what the tables tell (`rest.rs`). In a file without tables `unnamed.rs` looks at the first frames of every stream that calls itself sound. Other streams of sound of the same program are walked over at the same time, and `several.rs` makes tracks of one file out of their demuxers. FLV with several tracks is read in the same way, but walks over its tags once for each of them (`Walk::beside`). `pieces.rs` offers the bytes as a `Source`, which the demuxer of the bare format reads (`mpeg/`, `adts.rs`, `ac3.rs`), also for MPEG audio and AC-3 in WAV; `PiecesDemuxer` turns the places it tells into places in the file. `mpeg_ts/opus.rs` reads Opus, whose packets have headers of their own there, and `mpeg_ts/pcm_frames.rs` PCM, whose frames have headers too; `blu_ray.rs` and `studio.rs` tell it how the samples of Blu-ray and of SMPTE ST 302 are packed; `mpeg_ts/clock.rs` gives the frames of both their times. `latm.rs` reads AAC of broadcasts, whose packets begin at any bit and are moved to whole bytes. AAC in AVI has no headers, so `avi/mod.rs` lists its chunks as packets for `listed.rs` instead. The times of the units of MPEG-TS go along as `Input::told_times`; behind damage, or when packets are missing between two whole frames, `framed/told.rs` takes from them how many frames were lost, `latm.rs` in a way of its own. `mpeg_ps.rs` does the same for MPEG program streams, also with several streams of sound, and `avi/mod.rs` for AVI, whose PCM and ADPCM is then read in blocks (`pieces::open_blocks`). `avi/layout.rs` walks over an AVI for `repair` and searches the next chunk behind damage, `avi/keys.rs` finds the pictures a player can begin with; `avi/writer.rs` writes the chunks and the index of a new one, also for `cut`. `swapped.rs` puts bare AC-3 with the other order of bytes in its words into the usual one while it is read, so `repair` and `cut` write it in that as well. `dvd_pcm.rs` joins the bits of PCM of DVDs with 20 and 24 bits, which are stored apart.

### FLAC

Frames carry no length, so `flac/frames.rs` finds the end of each one: the place where the checksum is right and another header follows. When there is no such place, the frame is decoded to measure it, which tells a damaged frame from foreign bytes behind a good one; a damaged one reaches to the next header that fits the stream. A header is believed when its own checksum is right and, wherever headers are searched, when it also agrees with the format and the numbering of the stream. Numbers of frames and samples are kept as they are in the file (`expected`) and only become times, which start at 0, in a packet. The decoder checks the checksum of the frame, so its damage gets a time and becomes silence.

`ape/`: `header.rs` reads both forms of the header, `mod.rs` the table of offsets. Bytes are stored in words of 32 bits that are turned around, counted from the first frame, so a packet begins and ends with whole words turned back, and its first and last bytes may belong to its neighbours.

The features `flac`, `wavpack` and `ape` hold both the file and the codec, because the demuxer needs the headers and the length of frames.

### MPEG audio and other files of nothing but frames

`framed/` reads files whose frames tell their length in a short header. A format describes its headers in a `Syntax`; `Walker` tells what is at a place: a frame, a tag, damage or the end. A frame is believed when another one or the end follows it, a change of the stream only after several frames. `FramedDemuxer` counts times from the lengths of the frames and keeps an index while it reads, so seeking walks over headers only. `mpeg/` adds the syntax of MPEG audio and the Info, Xing and VBRI frames, which give the length and what an encoder added at both ends. `sbc.rs` and `dts.rs` only add a syntax and the search for the start; nothing decodes DTS, so the demuxer itself reports a last frame that is cut off (`Syntax::IS_NEVER_DECODED`). `dts/chunks.rs` finds the frames in the chunks of `.dtshd` and leaves the rest to it.

### Ogg

`ogg/page.rs` reads pages and finds the next one with a right checksum. `ogg/codec.rs` is all that depends on the codec: which packets are headers, and how many samples a packet has. A `Link` holds the streams that begin together, `Stream` the positions of its first and last sample, which are measured when the file is opened. `OggDemuxer` cuts one page at a time into packets: its position is the end of its last packet, from which the times of all of them follow backwards, so that times are right again behind any damage. After damage and a seek the first packet of Vorbis gives no sound, in the demuxer (`Timing::reset`) as in the decoder.

### MP4

`mp4/packed.rs` unpacks the compressed description of old QuickTime and offers the file with the plain one behind its end, before anything else reads it. `mp4/boxes.rs` reads headers of boxes and finds the next fragment when bytes are missing in one (`top`), so that the others keep their times, `movie.rs` walks over `moov` and describes the tracks, `entry.rs` the entry of a codec. `tables.rs` joins the tables of samples into runs of equal durations and pieces that follow each other. `tables/descriptions.rs` knows which description a chunk has: the first one that is used becomes that of the track, and a change is told by `Packet::new_track`. `fragments.rs` reads `moof` one at a time. Delay and length come from the edit list or, when it has no delay, from `iTunSMPB`. PCM is handed out in packets of many samples. Where the table counts the samples inside of blocks of ADPCM, `SampleTable::group` makes one packet of every block. Old files of QuickTime do the same with MP3, whose frames need not begin where a chunk does: `tables/frames.rs` walks from header to header through the bytes of all chunks when the file is opened, and `Rest` holds the part of a frame that lies in the next chunk. `tables/steady.rs` makes times even that only waver. Packets of all tracks come in the order of their bytes.

### Matroska and WebM

`matroska/ebml.rs` reads headers of elements, `tracks.rs` describes the tracks, `block.rs` splits blocks into packets, `walk.rs` goes from element to element and counts the times. `Walk` is a place in the file with all that is needed to go on from there. Times in the file are rounded to milliseconds, so `timing.rs` takes the length of a packet from its first bytes and the demuxer adds them up; the time of a block only counts when it tells of a gap. That is why a seek walks from the last known cluster over all blocks. Only in films, and when the place is more than 64 MiB away, `cues.rs` jumps there by the table of times (`Cues`): packets that all last equally long lie on a grid, so the rounded time tells which one it is. `packing.rs` undoes what makes packets smaller (bytes left out at their start, zlib of `src/inflate.rs`); a compressed one is unpacked to learn its length and kept until it is handed out. The checksum of a cluster is compared when it holds nothing but sound. `recovery.rs` finds the next block or cluster behind damage. `chain.rs` recognizes a file without its start by blocks that follow each other. `open.rs` reads what precedes the clusters and passes over damage in it as long as the tracks are described.

### CAF

`caf.rs` reads all chunks when the file is opened. PCM is found by its size, the packets of other codecs through the chunk `pakt`, whose sizes are added up to places. `containers/apple.rs` holds the configurations of codecs that CAF shares with MP4 and Matroska, `containers/channel_order.rs` the layouts of channels that it shares with AIFF and QuickTime.

When no signature fits, `containers/lost_start.rs` asks the formats whether the file is the rest of one of theirs (`ogg/seek.rs`, `mpeg_ts/`, `mpeg_ps.rs`, `wavpack/`, `flac/search.rs`, and `tails.rs` for those that only their last chunk tells). FLAC, WavPack, MPEG-TS and program streams are then read from the first whole frame or pack, with a problem about the start; the others are an error. `ContainerFormat::detect` takes no frames for bare ones when packs of a program stream follow, because the first pack of such a file holds frames as well. A repair of Ogg with Opus or Vorbis and of Matroska without headers reads through `prefixed.rs`, new headers in front of the old rest; `ogg/headless.rs` makes those of Opus, `ogg/headless/vorbis.rs` those of Vorbis.

`containers/leading_tags.rs` finds the end of ID3v2 in front of any format, also when its size is wrong, `containers/foreign_tags.rs` ID3v1 and APEv2 behind it.

## Codecs

### MPEG audio

`codecs/mpeg/`: `header.rs` is shared with the demuxer, `codecs/synthesis.rs` is the filter of 32 bands of all layers and of Musepack, `layer12.rs` holds layers I and II, `layer3/` one module for each step of layer III: `side_info`, `scale` (scalefactors), `spectrum` (Huffman codes), `stereo`, `hybrid` (aliases, IMDCT, overlap). Sound of a frame of layer III may begin up to 511 bytes in front of it. The decoder keeps these bytes; after a `reset` a frame that needs more of them is silent without an error. After an error the state goes on as if the frame had been silent. The reader and the check call `reset` after damage between packets, because then the kept bytes do not belong to the next frame.

### Musepack

`codecs/musepack/`: `header.rs` is shared with the demuxer, `tables.rs` holds the codes and is printed by `scripts/musepack_tables.py`, `books.rs` makes them quick to read, `sv7.rs` and `sv8.rs` read the frames of both versions, and `frame.rs` turns numbers and levels into the bands for the filter. Levels of version 7 count from the frame before, so the decoder keeps them; after a `reset` a band is silent until its level is told in full. A packet of version 8 depends on none before it.

### AC-3 and E-AC-3

`codecs/ac3/`: `header.rs` knows the length and the loudspeakers of a frame and joins frames for the same time to a `Group`, which is a packet. `plan.rs` reads what holds for a whole frame, and brings both formats into the same form. `block.rs` reads a block with a `Coded` (`coded.rs`) for each channel: `allocation.rs` computes how many bits each line has, `lines.rs` reads the lines, also those of the hybrid transform over six blocks (`vectors.rs`), `joining.rs` takes shared channels apart and `extension.rs` makes the high lines from low ones. `transform.rs` makes samples of them. `describe.rs` writes the boxes of MP4. `tables.rs` and `vectors.rs` are printed by `scripts/ac3_tables.py` from the text of the standard.

Frames of one packet follow each other in a bare file, so `Syntax::LOOK_BYTES` tells the walker of `containers/framed/` how far it has to look to find the end of the last one. MP4 mostly says two channels whatever the sound has; `containers/correction.rs` looks at the first packet and corrects the track, as it does for HE-AAC and for MPEG audio whose container tells another sample rate than most of its first frames. In MP4 the layer comes from the frames as well, because the container has one name for all of them.

### AAC

`codecs/aac/`: `config.rs` knows the elements of a frame and their loudspeakers, `adts.rs` the header of ADTS. `channel.rs` reads the data of a channel, `stereo.rs` fills in noise and undoes what joins two channels, `shaping.rs` runs the filters over the spectrum, `filterbank.rs` makes samples of it. `src/huffman.rs` holds the lookup that MPEG audio uses too.

HE-AAC lives in `codecs/aac/sbr/`. The core of an element goes through a filter bank with 32 bands (`qmf.rs`), `high.rs` copies low bands up and brings them to the levels that `levels.rs` reads for the bands of `bands.rs` and the times of `grid.rs`, and a filter bank with 64 bands makes the output. For one channel that sounds like two, `parameters.rs` reads how they differ and `stereo.rs` mixes the sound with an echo of it in between. `Replicator` in `mod.rs` holds all of it for one element. `rewrite.rs` describes silence in the high bands: the silent frame in front of a good one ends with the levels of the last good one for 6 ms, because the next frame may only tell how its own ones differ.

Containers count in the rate of the core. `containers/replication.rs` lets `codecs/aac/probe.rs` look at the first frames and then changes the rate and the channels of the track; the decoder compares them with the core and so knows what is wanted.

### WavPack in Matroska

The packets there have blocks without most of their headers. `Packing::WavPack` puts the headers back with `codecs/wavpack/stripped.rs` before anything else sees a packet, and takes them off again when a repair or a cut writes one. The silent packets of a repair are made of the last good one, as in a file of WavPack (`repair/filler.rs`). The checksum of a whole block is of its old header too and becomes padding.

### ADPCM

`codecs/adpcm/` has a module for each kind. Those of Microsoft and of IMA in WAV start anew in every block. The others go on from the last one: `ima.rs` for QuickTime, `adx.rs`, and the codecs for telephones `g722.rs` and `g726.rs` and `dfpwm.rs` with one bit for each sample, which have no blocks at all (`AdpcmKind::is_stream`), so that `BlockDemuxer` cuts packets of 4096 samples and `preroll` lets them settle after a seek. Those of Yamaha, Creative and Dialogic (`nibbles.rs`) have none either, but never settle, so a seek decodes from the start. `flash.rs` decodes the packets of FLV, which hold whole blocks and tell the bits of a sample.

### DSD

`containers/dsd.rs` reads the headers of DSF and DSDIFF; both have one piece of sound, so `blocks.rs` and `resize.rs` do the rest. DSF has 4096 bytes of each channel in turns and its tag at the end, whose place the header tells (`Counts::Behind`); DSDIFF has the channels byte by byte. `codecs/dsd.rs` keeps the last 60 bytes of each channel and adds up what every byte of a window of 64 gives, from tables computed once. The rate of a track is always that of the output.

### SBC

`codecs/sbc/`: `header.rs` reads the header with its checksum and the levels, shares out the bits and makes silent frames, `filter.rs` turns 4 or 8 bands into sound. The filter remembers ten blocks, which `preroll` covers after a seek.

### TrueHD and MLP

`codecs/truehd/`: `header.rs` reads the major sync, the directory of a unit with its substreams, and `Group`, all units from one major sync to the next, which is a packet of a bare file. `substream.rs` reads blocks and mixes the channels with the matrices of the last used substream, `channel.rs` has the codes of the values and both filters. The checksums of all substreams are compared, also of those that are not played. The filters go on from unit to unit, so after a reset the decoder gives silence until a substream begins anew, and `preroll` is the longest distance between two starts.

### GSM 06.10

`codecs/gsm/`: `mod.rs` reads the numbers of a frame in the order of its container (`GsmPacking`: one frame in 33 bytes, or two in 65 as Microsoft has them), `frame.rs` makes 160 samples of them in the arithmetic of the standard, bit for bit, and `rewrite.rs` has the silent frames for `repair`. Containers treat it like ADPCM, as blocks of the same size; so does `containers/gsm.rs`, which reads files of nothing but frames through `blocks.rs`. When its length is not that of whole frames, `gsm/shifted.rs` finds the frames behind missing bytes by their marks, so that they are played at their times; `repair/gsm.rs` puts silence where the gap was, so that they are in line again.

### Nellymoser

`codecs/nellymoser/`: a packet is a block of 64 bytes for 256 samples in two halves. `share.rs` finds from the levels how many bits each line has, `mod.rs` reads the lines and transforms them with the common `mdct.rs`.

### ALAC

`codecs/alac/`: `residual.rs` reads the adaptive codes of what the prediction left over, `predictor.rs` undoes the prediction, `mod.rs` the elements of a packet, the joined channels and their order.

### WavPack

`codecs/wavpack/`: `block.rs` reads the header of a block and its parts, `numbers.rs` the adaptive codes of what the prediction left over, with the rounding of hybrid files, `logarithm.rs` the logarithms in which levels and weights are stored, `prediction.rs` undoes the prediction, `low_part.rs` adds low bits of integers and rebuilds floating point. The code is generic over one or two channels. No block needs an earlier one. `rewrite.rs` changes headers, writes silent packets and finds the bits that explain a wrong checksum.

### Monkey's Audio

`codecs/ape/`: `numbers.rs` is the range decoder with the adaptive sizes of the numbers, `filter.rs` the long filters, `prediction.rs` the short ones of the versions, `mod.rs` joins the channels and compares the checksum. A frame needs nothing of the ones before it, but lasts up to 27 seconds, so it is decoded in parts of 1024 samples with a look at the flag to stop. The arithmetic is a type: `Usual` with 32 bits, `Wide` with 64 bits for samples of 32 bits, and `Interim` for files with 24 bits that some versions of the program wrote; it is tried when the checksum of a frame is wrong.

### Opus

`codecs/opus/`: `head.rs` parses `OpusHead`, `packet.rs` splits a packet into frames and tells its length without decoding, `range.rs` is the range decoder, which also reads plain bits from the end of a frame. `mod.rs` joins speech and music and the frames where one follows the other.

`silk/` decodes speech in exact integers with the rounding of libopus (`fixed.rs`), because a pure tone makes the smallest difference grow until the sound is another one: `frame.rs` reads the parameters, `lsf.rs` makes the filter, `excitation.rs` reads the pulses, `synthesis.rs` turns them into sound, and `mod.rs` separates left and right. `resample.rs` raises the sample rate to 48 kHz. `silk/tables.rs` is printed by `scripts/opus_tables.py` from the text of RFC 6716.

`celt/` decodes music with `f32`: `levels.rs` reads the levels of the bands, `allocation.rs` shares out the bits exactly as the encoder did, `form.rs` reads the lines of every band, splits bands with many bits, copies lower ones into those without pulses and joins the channels, `pulses.rs` finds a vector of pulses by its number, `synthesis.rs` turns lines into sound and filters it. The transform is `Dct4` with sizes of 120 to 960, for which `fft/fifteen.rs` adds the FFT with fifteen rows. `celt/tables.rs` holds the values of libopus.

The ignored test `test_vectors` compares the state of the range decoder after every packet with the official test vectors and writes the sound next to them; every sample is within one step of 16 bits.

### Speex

`codecs/speex/`: `head.rs` parses the header of Ogg, `mod.rs` walks through the frames and messages of a packet and joins the bands. `narrow.rs` decodes speech up to 4 kHz: `lines.rs` reads the filter, `shapes.rs` the pulses, `enhance.rs` is the comb filter that makes the tone clearer. `high.rs` adds a layer above, once for wide band and twice for ultra wide band, and `filter.rs` joins two bands into one of twice the sample rate. `stereo.rs` spreads one channel over two. `tables.rs` holds the values of libspeex.

### Vorbis

`codecs/vorbis/`: `headers.rs` parses the setup, `codebook.rs` reads codes and vectors, `floor.rs` the coarse shape and `residue.rs` the fine structure of the spectrum. `Modes` tells the length of a packet without decoding it, which Ogg needs. `mdct.rs` is the transform for all codecs with overlapping blocks, computed with the FFT of `fft.rs`.

`simd/` runs inner loops in a build for AVX2 when the processor has it: `dispatch!` calls an `#[inline(always)]` function in the right build, and code that is generic over `Vectors` works with four or eight numbers at once. In such functions closures and `array::from_fn` or `map` cost a lot, because the compiler does not always inline them and then calls a function for every instruction; loops do not have this problem. Look at the profile after a change.

`lanes.rs` computes four numbers at once in plain Rust, `math.rs` has the sine and cosine for tables made at compile time.

## Adding a format

A container needs a variant of `ContainerFormat` with its detection, a `Demuxer` in its own directory and an arm in `containers::open`; a codec needs a variant of `Codec`, a `Decoder` and an arm in `codecs::open`. Both need a cargo feature, samples in `scripts/make_samples.py`, a line in the tests of `tests/suite/corpus.rs` and `hostile.rs`, its settings in `scripts/large_corpus.py`, a codec also a line in `CODECS` of `fuzz/src/lib.rs`, an entry in [SOURCES.md](SOURCES.md) and the tables of `README.md`.

## Tests

`scripts/make_samples.py` (`just samples`) writes `tests/corpus/`: short sounds and, next to each, a JSON file with what ffmpeg reads from it. The tests compare the description, the MD5 of the native samples, reading through a file against memory, and what follows after a seek. `tests/suite/hostile.rs` cuts and corrupts every sample and watches the largest single allocation and the time.

`tests/suite/flac_damage.rs` damages every frame in turn and expects all others to stay as they are. `tests/suite/mpeg_damage.rs` cuts, joins and damages MPEG audio. Lossy samples have the sound that ffmpeg decodes next to them, as FLAC with 16 bits, and have to reach 55 dB. `scripts/compare_decoding.py` compares larger files, such as conformance streams, with ffmpeg and the MD5 inside of FLAC files.

`just corpus` generates hundreds of files with ffmpeg into `tmp/corpus/` (`scripts/large_corpus.py` lists the formats and their settings), compares what audia and ffmpeg decode and writes [results/FORMATS.md](results/FORMATS.md). `just damage` damages one file of every format, measures who finds it and what a repair gives back, and writes [results/DAMAGE.md](results/DAMAGE.md). Both skip formats that audia does not read yet and take a part of a name to run only some.

`just benchmark` (`scripts/benchmark.py`) makes one long file of every codec, decodes them with audia, Symphonia and ffmpeg in `bench/` and writes [results/SPEED.md](results/SPEED.md). Nothing else should run at that time.

`just fuzz <target>` runs a target of `fuzz/`: `read` (demuxer, seeking, `AudioReader`), `decode` (packets of any content), `check`, `repair` and `tags`. The seeds are made from the samples by `fuzz/examples/seeds.rs`; `fuzz/src/lib.rs` lists the codecs for `decode`.

`scripts/check_features.sh` (`just features`) runs clippy for each feature alone, also for a processor without an operating system, and then `tests/without_std.rs`, which decodes the samples of `tests/corpus/` with a library built without `std`.

## Without the standard library

`src/lib.rs` is `no_std` when the feature `std` is missing, so modules that do not need files import from `core` and `alloc`, also `Vec`, `Box`, `String` and `format!`. Computed tables use `LazyLock` of `lazy.rs`, which is the one of `std` or a small one around `once_cell`. A module that calls a function such as `sin` or `sqrt` imports the trait `Float` of `float.rs` for builds without `std`. Memory that is given back by a thread of its own (`control.rs`) is given back at once there.
