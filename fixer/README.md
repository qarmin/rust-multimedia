# mmfix

One program that damages audio, image and video files and repairs them with [audia](../audia), [imagia](../imagia) and [vidia](../vidia), to see what a repair really does. The kind of a file is taken from its extension (`--kind` overrides it).

```
just verify            # the whole flow: samples of 26 formats (needs ffmpeg), 36 damages each, repair, tables, logs in tmp/mmfix/all
just install            # all programs and mmfix into ~/.cargo/bin (just install fixer: only mmfix)
mmfix all               # what `just verify` runs; --kinds, --samples, --only, --from DIR, --jobs, --timeout narrow it
mmfix list              # the 36 kinds of damage and the samples of `all`
mmfix make video.mp4    # one damaged copy for each of them in tmp/mmfix/video_mp4
mmfix check video.mp4   # make + repair every copy + table of before and after
mmfix check DIR         # the same for a directory of `make`
mmfix repair a.flac b.png c.mkv   # repair single files and say what came back
mmfix health a.flac     # how much can be read, and how many problems
```

`check` repairs every copy in a process of its own (`--jobs` at a time, one for each core by default), so a hang (`--timeout`, 600 s by default), a panic or a kill for lack of memory costs one row, marked `HANGS` or `CRASHED`. Next to the copies it writes `report.md` (the table), `results.json`, `check.log` (the timeline of the whole run), `fixed/` (the repaired files) and `logs/NAME.log` for every copy: what the worker did, its panic message and backtrace. Read the log of a row with a bad verdict first.

The tables and the progress are plain output of the program; `handsome_logger` writes only the log files (`all.log` or `check.log`, and `logs/NAME.log` of every copy, with the steps of the worker).

Columns of the table: what can be read before the repair and after it (frames of a video, seconds of sound, rows of a picture) and how many problems the library finds, each as a share of the healthy original. Verdicts: `IMPROVED`, `same`, `WORSE`, `MIXED` (more of one thing, less of another), `NOT FIXED`, `untouched` (nothing was wrong), `HANGS`, `CRASHED`, `FAILED`. Exit code 1 when a verdict needs a look.

Rows of a picture that a repair filled in count as read, so the share of a repaired picture is always 100%; for pictures read `before` and the repair line.
