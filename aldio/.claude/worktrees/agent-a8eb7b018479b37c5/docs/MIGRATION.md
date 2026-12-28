# From symphonia, lofty and rusty-chromaprint to aldio

For applications such as czkawka that check files, read tags and compare fingerprints. `examples/check_files.rs` and `examples/similar_files.rs` do all of this for many files on all cores.

## Checking whether a file is broken

| symphonia | aldio |
|---|---|
| `get_probe().probe(..)`, `make_audio_decoder(..)`, loop over `next_packet` and `decode` | `check(FileSource::open(path)?, &CheckOptions { control, stop_early: true, .. })` |
| a flag that is read between two packets, `Ok(None)` when it is set | `Cancel::from_flag(flag)` in `Control`, `ErrorKind::Cancelled` when it is set, also while the file is opened |
| any error of a packet means broken | `Verdict::Damaged` with places and times in `Report::problems` |
| an unknown codec is an error like others | `Verdict::Unsupported` or `ErrorKind::UnknownFormat`, never damage |
| the end of the file inside of a packet counts as the end of the sound | `Verdict::Damaged`, the end is missing |

`check` looks at all tracks. `Depth::Structure` is faster and does not decode.

## Fingerprints

| symphonia with rusty-chromaprint | aldio |
|---|---|
| decode the first track with a sample rate, `Fingerprinter::consume`, `finish` | `fingerprint(FileSource::open(path)?, &options)`, also for videos; `ReaderOptions::track` chooses another track |
| own handling of damaged packets | silence of the same length; `ReaderOptions::strict` stops instead |
| length counted from the samples | `probe(..)?.tracks`, `Track::duration`; when a file does not tell it, `Fingerprint::duration` |
| `Configuration::preset_test1()` | always the usual algorithm of Chromaprint, whose fingerprints AcoustID and `fpcalc` use. They are not those of `preset_test1`, which has other classifiers: of the same song half of the bits differ, as between unrelated sounds, and `match_fingerprints` finds nothing in common. A cache of old fingerprints cannot be used and has to be computed anew (`preset_test2` is the algorithm of aldio: 1 % of the bits differ, all of the song matches). `bench/src/bin/chromaprint.rs` makes this comparison |
| own search for silent files | silence never counts as a common part |
| `Vec<u32>` | `Fingerprint::words`, with the feature `serde` stored as a list of numbers |

An application that needs the samples for something else in the same pass gives the blocks of an `AudioReader` to `Fingerprinter::push`.

## Comparing

| rusty-chromaprint | aldio |
|---|---|
| `match_fingerprints(&a, &b, config)` | `compare(&a, &b, &CompareOptions { min_duration, max_difference, .. })` |
| `Segment::score`, lower is better | `Match::difference`, bits of 32 that differ on average, and `Match::similarity` |
| `Segment::duration(config)` | `Match::duration()` |
| sum of the lengths of all segments | `Match::total_duration(&matches)`, which counts shared places once |
| every file with every other one | `Index::new(fingerprints, &control)`, then `similar_behind(number, &options)` for each file, from as many threads as wanted |

Two differences: a file shorter than twice `min_duration` needs only half of its own length, and `Match::difference` is not computed exactly like the score, so limits have to be tried again.

## Tags

| lofty | aldio |
|---|---|
| `read_from(&mut file)`, `primary_tag()`, then the other `tags()` for what is missing | `tags::read(FileSource::open(path)?, &TagOptions::default())`, `Tags::get(&TagKey::Title)` looks through all tags |
| `ItemKey::TrackTitle`, `TrackArtist`, `Year`, `Genre` | `TagKey::Title`, `Artist`, `Date`, `Genre` |
| `properties().duration()`, `audio_bitrate()` | `probe`, `Track::duration`, `Track::bit_rate` (in bits, not kilobits, for each second) |
| `save_to_path` | `tags::write_file(path, &TagEdit, &control)` |

`Date` holds what the file says, which may be a whole date.

## What is missing

WMA, Musepack, TTA and Monkey's Audio of versions before 3.93 are not decoded; `check` calls such files `Unsupported`, or `Damaged` when a part of them is missing. Their length and tags can be read. `TODO.md` has the whole list.

## Many threads

All options and results are `Send` and `Sync`, one `Control` can be used for all files, and nothing is global. Every operation returns within 50 ms after the flag was set, also in the middle of a large file. `Progress` counts the bytes of a file, so a bar over all files is their sum.
