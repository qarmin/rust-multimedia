# Speed

Written by `just benchmark`: 120 seconds of made up stereo music in every codec, decoded from memory to interleaved `f32` by one thread. The numbers tell how many seconds of sound are decoded in a second, the best of 15 runs, the libraries in turns; `audia / X` is our speed divided by that of the other one, so above 1 audia is faster. Other programs on the machine lower all speeds, so compare these columns and not the speeds of two runs. Symphonia 0.6.1 is built with the same settings (`release`); ffmpeg is the one of the system (ffmpeg version 8.0.1-3ubuntu2), called through libavformat and libavcodec with one thread, and only decodes: its samples stay in the form of its decoder, while the other two also make interleaved `f32`. The file of Musepack holds random sound, because no encoder is at hand. `bench/` is a crate of its own, so that Symphonia (MPL-2.0) and ffmpeg (LGPL) are no dependencies of the library.

Processor: 11th Gen Intel(R) Core(TM) i5-11500H @ 2.90GHz

| file | audia | Symphonia | audia / Symphonia | ffmpeg | audia / ffmpeg |
|---|---|---|---|---|---|
| pcm_s16.wav | 12029 | 6591 | 1.83 | 5805 | 2.07 |
| pcm_s24.wav | 6436 | 5359 | 1.20 | 12487 | 0.52 |
| pcm_f32.wav | 12282 | 3959 | 3.10 | 24188 | 0.51 |
| pcm_s16.aiff | 8974 | 6166 | 1.46 | 21145 | 0.42 |
| alaw.wav | 6344 | 3905 | 1.62 | 22693 | 0.28 |
| adpcm_ms.wav | 4537 | 3485 | 1.30 | 3882 | 1.17 |
| adpcm_ima.wav | 5398 | 3996 | 1.35 | 4411 | 1.22 |
| flac_16.flac | 2065 | 1794 | 1.15 | 1298 | 1.59 |
| flac_24_96k.flac | 776 | 652 | 1.19 | 558 | 1.39 |
| flac_16.mka | 2184 | 1951 | 1.12 | 1441 | 1.52 |
| flac_16.ogg | 2047 | 1835 | 1.12 | 1356 | 1.51 |
| alac_16.m4a | 495 | 440 | 1.13 | 476 | 1.04 |
| alac_24.caf | 459 | 420 | 1.09 | 449 | 1.02 |
| wavpack_16.wv | 823 | unsupported |  | 629 | 1.31 |
| mp3_128k.mp3 | 2488 | 1399 | 1.78 | 1921 | 1.30 |
| mp3_320k.mp3 | 1746 | 1111 | 1.57 | 1501 | 1.16 |
| layer_2.mp2 | 2976 | 1985 | 1.50 | 1341 | 2.22 |
| aac_lc.m4a | 2700 | 2120 | 1.27 | 2656 | 1.02 |
| aac_lc.aac | 2594 | 2120 | 1.22 | 2410 | 1.08 |
| vorbis.ogg | 2193 | 1649 | 1.33 | 1991 | 1.10 |
| vorbis.webm | 2178 | 1652 | 1.32 | 2021 | 1.08 |
| opus_128k.opus | 699 | unsupported |  | 779 | 0.90 |
| opus_speech_24k.opus | 1114 | unsupported |  | 1613 | 0.69 |
| ac3.ac3 | 1489 | unsupported |  | 1980 | 0.75 |
| eac3.eac3 | 1445 | unsupported |  | 2006 | 0.72 |
| adx.adx | 2333 | unsupported |  | 4778 | 0.49 |
| g722.wav | 1827 | unsupported |  | 2949 | 0.62 |
| sbc.sbc | 514 | unsupported |  | unsupported |  |
| nellymoser.flv | 1858 | unsupported |  | 1648 | 1.13 |
| speex_8k.ogg | 3148 | unsupported |  | 2928 | 1.08 |
| speex_32k.ogg | 1159 | unsupported |  | 755 | 1.54 |
| musepack_8.mpc | 1691 | unsupported |  | 970 | 1.74 |
