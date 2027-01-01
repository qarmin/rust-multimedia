# mmfix

One program that damages audio, image and video files and repairs them with [audia](../audia), [imagia](../imagia) and [vidia](../vidia), to see what a repair really does. The kind of a file is taken from its extension (`--kind` overrides it).

```
just verify            # the whole flow: samples of 26 formats (needs ffmpeg), 36 damages each, repair, tables, logs in ./mmfix_all
just install            # all programs and mmfix into ~/.cargo/bin (just install fixer: only mmfix)
mmfix all               # what `just verify` runs; --kinds, --samples, --only, --from DIR, --jobs, --timeout narrow it
mmfix list              # the 36 kinds of damage and the samples of `all`
mmfix make video.mp4    # one damaged copy for each of them in video_mmfix/damaged, next to video.mp4
mmfix check video.mp4   # make + repair every copy + table of before and after
mmfix check photo.jpg --reference-original   # the same with the healthy file as reference; --reference FILE names others
mmfix check DIR         # the same for a directory of `make`
mmfix repair a.flac b.png c.mkv   # repair single files and say what came back
mmfix health a.flac     # how much can be read, and how many problems
```

`check` repairs every copy in a process of its own (`--jobs` at a time, by default one for every four cores, as a repair uses several), so a hang (`--timeout`, 600 s by default), a panic or a kill for lack of memory costs one row, marked `HANGS` or `CRASHED`. Next to the copies it writes `report.md` (the table), `results.json`, `check.log` (the timeline of the whole run), `fixed/` (the repaired files) and `logs/NAME.log` for every copy: what the worker did, its panic message and backtrace. Read the log of a row with a bad verdict first.

Progress and steps are logged with the time by `handsome_logger` to standard error and into `check.log` (`all.log` for `all`); the tables are plain output on standard output, so they can be piped. `logs/NAME.log` of every copy has the steps of its worker.

The results of `mmfix check dir/Q.mp4` are in `dir/Q_mmfix/`: `damaged/` (the copies), `fixed/` (the repaired files), `logs/`, `report.md`, `results.json`, `check.log`, `manifest.json`.

Columns of the table: what can be read before the repair and after it (frames of a video, seconds of sound, rows of a picture) and how many problems the library finds, each as a share of the healthy original. For videos also how many pictures equal one of the original bit for bit (`exact`) and how many do not (`wrong`); the verdict goes by these, not by what the library says about itself. A repair keeps damaged pictures, so `wrong` may well grow: with as many exact ones that is an improvement over a gap. Verdicts: `IMPROVED`, `same`, `WORSE`, `MORE LOST` (fewer errors, but also fewer right pictures), `MORE ERRORS` (of a video: more wrong pictures and no error that tells of them; of the others: more that can be read, but also more errors), `NOT FIXED`, `untouched` (nothing was wrong), `MISSED` (the library sees nothing wrong, but pictures are missing or differ), `HANGS`, `CRASHED`, `FAILED`. Exit code 1 when a verdict needs a look.

Rows of a picture that a repair filled in count as read, so the share of a repaired picture is always 100%; for pictures read `before` and the repair line.
