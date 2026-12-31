# TODO

## mmfix check: what the table cannot say yet

- Pictures that differ from the original only a little count as `wrong` like those that are destroyed; a third number (nearly right, by a small mean difference) would tell them apart.
- `ms` of a row is wall time with `--jobs` copies running at once; the CPU time of the worker would not depend on the others.
- `check` and `repair` always keep damaged pictures, as `repair_video` in `src/repair.rs` uses the default options of vidia; a switch for `RepairOptions::only_whole` and `keep_gaps` is missing.
- `--reference FILE` for `check` and `repair`, and `--reference-original` for `check` (the healthy file as the reference of every copy): a repair of a file without its description (`CUTHEAD*`) is only complete with a reference (rotation, colour, times), and the table should say how much better it gets.
- Ask ffmpeg as well, when it is installed (`ffmpeg -v error -i FILE -f null -`, number of complaints, and `ffprobe` for the duration of video and sound): `Q-SWAPBIG.repaired.mp4` has 662 complaints about AAC that vidia's `check` does not see. A column `ffmpeg` in `report.md`, no part of the verdict.
- `check` of audio and images has only been tried on synthetic samples (`mmfix all`); run it on real files and read the rows with `NOT FIXED`: `tiff` loses 23 of 36 copies, `ogg_vorbis` 15 of 36, `webp` 12 of 36; many are `CUTHEAD*` and `NOISEHEAD*`, where nothing tells the format, but `tiff` `CUT*` and `HOLE*` look like an `imagia` gap.

## Verify

- The thumbnail comparison of `scripts/compare_frames.py` uses 64x36 gray pictures and thresholds of 1.5 and 6 chosen by eye on `Q.mp4`; check them on a second, dark and a third, fast video before they enter the verdict.
- `mmfix all` makes its samples with ffmpeg 10 seconds long: with such short files `*1M` damages are the whole file; try 60 seconds.
