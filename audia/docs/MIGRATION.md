# From symphonia, lofty and rusty-chromaprint to audia

For applications such as czkawka that check files, read tags and compare fingerprints. `examples/check_files.rs` and `examples/similar_files.rs` do all of this for many files on all cores. `tests/suite/czkawka.rs` has the functions of czkawka that use the three crates with the same names, arguments and results, written with audia alone, to be copied from.

```toml
audia = { version = "0.1", default-features = false, features = ["std", "containers", "codecs", "check", "fingerprint", "tags", "simd"] }
```

An application with a `Cargo.lock` has to raise the crates that it shares with audia, or Cargo finds no version for both: `cargo update crc32fast serde memchr`. Another dependency that brings symphonia or rusty-chromaprint along (`similario_core` in czkawka) keeps them in the program.

`ContainerFormat::ALL` with `extensions()` and `video_extensions()` replaces lists of endings of names that are worth opening.

## Checking whether a file is broken

| symphonia | audia |
|---|---|
| `get_probe().probe(..)`, `make_audio_decoder(..)`, loop over `next_packet` and `decode` | `check(FileSource::open(path)?, &CheckOptions { control, stop_early: true, .. })` |
| a `File` that is open already | `FileSource::from_open(file, path)`, or `SeekSource` for anything else that can be read and sought |
| a flag that is read between two packets, `Ok(None)` when it is set | `Cancel::from_flag(flag)` in `Control`, `ErrorKind::Cancelled` when it is set, also while the file is opened |
| any error of a packet means broken | `Verdict::Damaged` with places and times in `Report::problems` |
| a file that is not recognized is an error | `Report::is_unrecognized`; an application that calls a file named `.mp3` broken when nothing of an MP3 is in it asks for this |
| an unknown codec is an error like others | `Verdict::Unsupported` or `ErrorKind::UnknownFormat`, never damage |
| the end of the file inside of a packet counts as the end of the sound | `Verdict::Damaged`, the end is missing |

`check` looks at all tracks. `Depth::Structure` is faster and does not decode.

## Fingerprints

| symphonia with rusty-chromaprint | audia |
|---|---|
| decode the first track with a sample rate, `Fingerprinter::consume`, `finish` | `fingerprint(FileSource::open(path)?, &options)`, also for videos; `ReaderOptions::track` chooses another track |
| own handling of damaged packets | silence of the same length; `ReaderOptions::strict` stops instead |
| length counted from the samples | `probe(..)?.tracks`, `Track::duration`; when a file does not tell it, `Fingerprint::duration` |
| `Configuration::preset_test1()` | always the usual algorithm of Chromaprint, whose fingerprints AcoustID and `fpcalc` use. They are not those of `preset_test1`, which has other classifiers: of the same song half of the bits differ, as between unrelated sounds, and `match_fingerprints` finds nothing in common. A cache of old fingerprints cannot be used and has to be computed anew (`preset_test2` is the algorithm of audia: 1 % of the bits differ, all of the song matches). `bench/src/bin/chromaprint.rs` makes this comparison |
| own search for silent files | not needed: silence never counts as a common part, neither whole files of it nor long pauses. `fingerprint::analyze` tells `Analysis::is_silent` where it is wanted |
| `Vec<u32>` | `Fingerprint::words`, with the feature `serde` stored as a list of numbers |

An application that needs the samples for something else in the same pass gives the blocks of an `AudioReader` to `Fingerprinter::push`.

## Comparing

| rusty-chromaprint | audia |
|---|---|
| `match_fingerprints(&a, &b, config)` | `compare(&a, &b, &CompareOptions { min_duration, .. })` |
| `segments.retain(\|s\| s.score < limit)` | `CompareOptions { max_difference: limit, is_whole_part_limited: true, .. }`. Without the second field a strict limit finds the best pieces of a changed copy, which the score of a segment in rusty-chromaprint does not |
| `Segment::score`, lower is better | `Match::difference`, bits of 32 that differ on average, and `Match::similarity` |
| `Segment::duration(config)` | `Match::duration()` |
| sum of the lengths of all segments | `Match::total_duration(&matches)`, which counts shared places once |
| own verdict from that sum, the lengths of both files and their ratio | `Shared::new(&a, &b, &matches).relation(&limits)`: `Same`, `FirstContainsSecond`, `SecondContainsFirst`, `Overlap` or `Different`; `Shared::first` and `second` are the shares behind it |
| every file with every other one | `Index::new(fingerprints, &control)`, then `similar_behind(number, &options)` for each file, from as many threads as wanted |

Limits: leave `max_difference` at its default when the user has nothing to choose. In [SIMILAR.md](results/SIMILAR.md) none of 560 pairs of different sound had a part of 5 s in common with it, and none even at 11, while limits such as 2 or 3 miss copies with other bass and treble or very low bit rates. `Match::difference` of the same part is about as large as `Segment::score`, but the scale says how much a copy was changed and not how sure the match is, so a user should rather choose the shares. The settings that czkawka has today keep their meaning with `is_whole_part_limited`; the share of the shorter file is `shared.first.max(shared.second)`. Without such settings its presets become:

| czkawka | audia |
|---|---|
| similar music, segment of at least 10 s | `CompareOptions::min_duration` of 10 s, every `Relation` but `Different` |
| videos, "identical" (90 % of the shorter, ratio of the lengths 0.85) | `Relation::Same` with `RelationLimits::same` of 0.85 |
| videos, "clip" (80 % of the shorter) | `Same` or one of `..Contains..`, default limits |
| videos, "similar" (25 % of the shorter) | everything but `Different`, `RelationLimits::overlap` of 0.25 |

The test files of czkawka agree: `base.mp3` is as a whole in `base_low_quality.mp3` (a longer file with a low bit rate), `base_start.mp3` and `base_end.mp3` are parts of both, and `base_messed.mp3` has nothing in common with any of them. Its tests with the limits 0.2, 0.5 and 0.8 tell apart how much each copy was changed (0.2, 0.5 and 0.7 bits here, 0.1, 0.5 and 0.8 there).

A file shorter than twice `min_duration` needs only half of its own length.

## Tags

| lofty | audia |
|---|---|
| `read_from(&mut file)` | `overview(FileSource::open(path)?, &TagOptions { control, .. })`: tags, length and bit rate in one call, without decoding |
| `primary_tag()`, then the other `tags()` for what is missing | `Overview::tags`; `Tags::get(&TagKey::Title)` looks through all tags and passes over empty fields |
| `ItemKey::TrackTitle`, `TrackArtist`, `Genre` | `TagKey::Title`, `Artist`, `Genre` |
| `ItemKey::Year` | `Tags::year()`, four digits; `TagKey::Date` is the text as the file has it, which may be a whole date |
| `properties().duration()` | `Overview::duration()` |
| `properties().audio_bitrate()`, in kilobits | `Overview::kilobits()`; `Overview::bit_rate()` is in bits |
| a panic caught with `catch_unwind` | not needed; `Overview::info` holds the error when only the tags could be read, and `Tags::problems` the other way round |
| `save_to_path` | `tags::write_file(path, &TagEdit, &control)` |

`bench/src/bin/tags.rs` compares both field by field, with lofty called as czkawka does it. Where they differ:

- Year: lofty 0.25 has `ItemKey::Year` only for ID3v1 and a field `YEAR` of Vorbis Comment. What nearly all files have (`TYER` and `TDRC` of ID3v2, `DATE`, `©day` of MP4, `Year` of APEv2, `ICRD`) is `RecordingDate` there, so czkawka shows no year for them, also not for its own test files. audia gives it. Two tests of czkawka expect the empty year (`test_same_music_by_tags_year`, `test_same_music_by_tags_all_criteria`): with audia all five files have the year 2024 and form one group.
- Several artists: both give the first one, but of two frames `TPE1` lofty gives the last. In ID3v2.3 both leave `One/Two` as it is.
- Several tags: lofty takes ID3v1 before APEv2, which cuts names after 30 letters; audia takes it last. Spaces that fill up ID3v1 are removed.
- Genre: the names of numbers may differ in upper and lower case. `(17)My Rock` is `My Rock` here and `Rock` there.
- Length: that of the sound without the delay and padding of the encoder, so an MP3 has the length of the FLAC it was made from. It may be up to 0.1 s shorter than with lofty, which can change the whole seconds.
- Bit rate: always the average of the coded sound, without tags and covers. lofty tells the nominal rate of Vorbis, which can be twice the real one. Files of a few seconds come out higher than their nominal rate, because the bytes of the encoder delay count; from about 20 seconds on an MP3 of 128 kbit/s shows 128.
- Without the numbers of the encoder (Info or Xing) lofty takes the first frame of an MP3 for all others: a file with a variable rate of 12 s had 2 s. audia counts the frames, above 16 MiB it estimates from frames in 32 places (`Overview::is_estimated`).
- WAV and AIFF with ADPCM, RF64 and FLAC of unknown length have wrong lengths or bit rates in lofty.

Files of 800 MB take milliseconds from memory and less than a second from a disk, except for MPEG-TS and Flash Video, which are read as a whole.

## What is missing

WMA, TTA, DTS and Monkey's Audio of versions before 3.93 are not decoded; `check` calls such files `Unsupported`, or `Damaged` when a part of them is missing. Their length and tags can be read. `TODO.md` has the whole list.

## Many threads

All options and results are `Send` and `Sync`, one `Control` can be used for all files, and nothing is global. Every operation returns within 50 ms after the flag was set, also in the middle of a large file. `Progress` counts the bytes of a file, so a bar over all files is their sum.
