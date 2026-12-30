# TODO

## mmfix check: what the table cannot say yet

- The verdict compares counts of frames and errors, so it calls `MIXED` what is a loss: `Q.mp4` (HEVC 1080p, 584 frames) with `FLIP` keeps 44 frames of 584 after repair, and ffmpeg decodes 249 pictures of the damaged copy bit for bit as the original. Judge by pictures that equal those of the original (as `scripts/compare_frames.py` does: same / close / BAD / missing by presentation time) and show them as columns next to the counts of the library; the library's own "0 errors" proved wrong for files with guessed settings (next item). Put the check into `health.rs` (`Health` gets `exact`, `wrong`), with an ffmpeg-free comparison through vidia itself (decode the original once, keep thumbnails, match by time, fall back to order when the times were made anew).
- Files with "index rebuilt" (`CUTHEAD*`, `ZEROHEAD`, `NOISEHEAD4K` of `Q.mp4`) decode without an error in vidia and ffmpeg but are blocky and drift away from the original from the first picture to the next key picture (frame 27 of `Q-CUTHEAD1K.repaired.mp4` next to that of `Q.mp4`: blocks in the dark band). Only a comparison with the original shows it; see `vidia/docs/TODO.md`, "Repair".
- Run every copy a second time with `keep_damaged` (a column `all frames`): with it `FLIP` would keep 584 frames with artifacts instead of 44 clean ones, and which of the two a person wants is theirs to say. `RepairOptions::keep_damaged` is in `src/repair.rs` (`repair_video`); audia and imagia have no such switch, their rows stay empty.
- `--reference FILE` for `check` and `repair`, and `--reference-original` for `check` (the healthy file as the reference of every copy): a repair of a file without its description (`CUTHEAD*`) is only complete with a reference (rotation, colour, times), and the table should say how much better it gets.
- Ask ffmpeg as well, when it is installed (`ffmpeg -v error -i FILE -f null -`, number of complaints, and `ffprobe` for the duration of video and sound): `Q-SWAPBIG.repaired.mp4` has 662 complaints about AAC that vidia's `check` does not see. A column `ffmpeg` in `report.md`, no part of the verdict.
- `ms` of a row is wall time with `--jobs` copies running at once (24 on this machine), so it is inflated and noisy: `Q.mp4` (42 MB) rows of 5 minutes are one thread each, not a slow single run. Measure CPU time of the worker (`getrusage` of the child) or default `--jobs` to a quarter of the cores, and print the slowest rows at the end.
- The verdict `MIXED` hides the direction: split it into `MORE LOST` (fewer pictures than before, no errors left) and `MORE ERRORS`.
- A step of the worker that takes minutes says nothing in its log between "repairing" and the result: let the library's progress (`Control`) print a line every 10 seconds into `logs/NAME.log`.
- `check` of audio and images has only been tried on synthetic samples (`mmfix all`); run it on real files and read the rows with `NOT FIXED`: `tiff` loses 23 of 36 copies, `ogg_vorbis` 15 of 36, `webp` 12 of 36; many are `CUTHEAD*` and `NOISEHEAD*`, where nothing tells the format, but `tiff` `CUT*` and `HOLE*` look like an `imagia` gap.

## Verify

- The thumbnail comparison of `scripts/compare_frames.py` uses 64x36 gray pictures and thresholds of 1.5 and 6 chosen by eye on `Q.mp4`; check them on a second, dark and a third, fast video before they enter the verdict.
- `mmfix all` makes its samples with ffmpeg 10 seconds long: with such short files `*1M` damages are the whole file; try 60 seconds.
