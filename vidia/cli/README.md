# vidia-cli

The `vidia` command: the [vidia](https://github.com/qarmin/rust-multimedia/tree/main/vidia) library from a shell.

```
vidia probe *.mkv                                 # container, tracks and duration
vidia check films/*.mp4                           # intact, damaged (and where) or unsupported
vidia repair damaged.mp4 -o repaired/             # what is left, in a new file that plays
vidia decode film.mkv --png frame.png --at 1:30   # one frame, or all of them with --y4m
vidia pictures film.mp4 --sheet 4x3               # small pictures on one sheet
vidia encode film.avi -o film.mp4
vidia compare film.avi film.mp4                   # PSNR and SSIM against the original
vidia similar *.mp4                               # the same content, whatever the size, codec or bit rate
```

`vidia help <command>` lists all options. The feature `hardware` adds decoding and encoding by the graphics card.
