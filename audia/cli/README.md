# audia-cli

The `audia` command: the [audia](https://github.com/qarmin/rust-multimedia/tree/main/audia) library from a shell.

```
audia info *.flac                                   # container, codec, format and length
audia check music/*.mp3                             # intact, damaged (and where) or unsupported
audia repair damaged.ogg -o repaired/               # a new file from what is left, nothing is encoded again
audia cut film.m4a -o part.m4a --start 10 --end 60  # a part, without encoding
audia decode song.opus -o song.wav
audia tags song.mp3                                 # shows the tags, or changes them
audia hash *.flac                                   # stays the same when only the tags change
audia similar *.mp3                                 # files that sound the same or share a part
```

`audia help <command>` lists all options. `check` and most other commands take `--json`. The exit code is 0 when all is well, 1 for damaged files, 2 for unsupported ones, 3 when something failed and 130 when it was stopped.
