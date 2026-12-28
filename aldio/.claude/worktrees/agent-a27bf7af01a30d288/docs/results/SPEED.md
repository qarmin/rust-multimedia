# Speed

Written by `just benchmark`: 120 seconds of made up stereo music in every codec, decoded from memory to interleaved `f32` by one thread. The numbers tell how many seconds of sound are decoded in a second, the best of 15 runs, both libraries in turns; the last column is ours divided by that of Symphonia 0.6.1, so above 1 aldio is faster. Other programs on the machine lower both speeds, so compare the last column and not the speeds of two runs. Both are built with the same settings (`release`) and used through their public API as an application would. `bench/` is a crate of its own, so that Symphonia (MPL-2.0) is no dependency of the library.

Processor: 11th Gen Intel(R) Core(TM) i5-11500H @ 2.90GHz

| file | aldio | Symphonia | aldio is faster by |
|---|---|---|---|
| pcm_s16.wav | 4589 | 2770 | 1.66 |
| pcm_s24.wav | 3185 | 2003 | 1.59 |
| pcm_f32.wav | 5803 | 1831 | 3.17 |
| pcm_s16.aiff | 4028 | 2858 | 1.41 |
| alaw.wav | 2978 | 1695 | 1.76 |
| adpcm_ms.wav | 2181 | 1463 | 1.49 |
| adpcm_ima.wav | 3012 | 1618 | 1.86 |
| flac_16.flac | 1325 | 1169 | 1.13 |
| flac_24_96k.flac | 390 | 299 | 1.31 |
| flac_16.mka | 1057 | 837 | 1.26 |
| flac_16.ogg | 1001 | 772 | 1.30 |
| alac_16.m4a | 227 | 235 | 0.97 |
| alac_24.caf | 238 | 236 | 1.01 |
| wavpack_16.wv | 437 | unsupported | |
| mp3_128k.mp3 | 871 | 718 | 1.21 |
| mp3_320k.mp3 | 579 | 502 | 1.15 |
| layer_2.mp2 | 1345 | 1256 | 1.07 |
| aac_lc.m4a | 1277 | 1224 | 1.04 |
| aac_lc.aac | 1193 | 1044 | 1.14 |
| vorbis.ogg | 1137 | 1140 | 1.00 |
| vorbis.webm | 1001 | 879 | 1.14 |
| opus_128k.opus | 427 | unsupported | |
| opus_speech_24k.opus | 581 | unsupported | |
| ac3.ac3 | 667 | unsupported | |
| adx.adx | 2411 | unsupported | |
