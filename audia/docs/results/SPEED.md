# Speed

Written by `just benchmark`: 120 seconds of made up stereo music in every codec, decoded from memory to interleaved `f32` by one thread. The numbers tell how many seconds of sound are decoded in a second, the best of 15 runs, both libraries in turns; the last column is ours divided by that of Symphonia 0.6.1, so above 1 audia is faster. Other programs on the machine lower both speeds, so compare the last column and not the speeds of two runs. Both are built with the same settings (`release`) and used through their public API as an application would. The file of Musepack holds random sound, because no encoder is at hand. `bench/` is a crate of its own, so that Symphonia (MPL-2.0) is no dependency of the library.

Processor: 11th Gen Intel(R) Core(TM) i5-11500H @ 2.90GHz

| file | audia | Symphonia | audia is faster by |
|---|---|---|---|
| pcm_s16.wav | 11296 | 5788 | 1.95 |
| pcm_s24.wav | 4076 | 2793 | 1.46 |
| pcm_f32.wav | 10631 | 3233 | 3.29 |
| pcm_s16.aiff | 8172 | 6016 | 1.36 |
| alaw.wav | 3166 | 1960 | 1.62 |
| adpcm_ms.wav | 3610 | 3155 | 1.14 |
| adpcm_ima.wav | 4860 | 4096 | 1.19 |
| flac_16.flac | 2076 | 1743 | 1.19 |
| flac_24_96k.flac | 766 | 620 | 1.24 |
| flac_16.mka | 2283 | 1916 | 1.19 |
| flac_16.ogg | 2188 | 1804 | 1.21 |
| alac_16.m4a | 488 | 438 | 1.11 |
| alac_24.caf | 448 | 405 | 1.11 |
| wavpack_16.wv | 768 | unsupported | |
| mp3_128k.mp3 | 1704 | 1312 | 1.30 |
| mp3_320k.mp3 | 1292 | 1055 | 1.22 |
| layer_2.mp2 | 2423 | 1883 | 1.29 |
| aac_lc.m4a | 2285 | 2020 | 1.13 |
| aac_lc.aac | 2250 | 2047 | 1.10 |
| vorbis.ogg | 1674 | 1584 | 1.06 |
| vorbis.webm | 1661 | 1567 | 1.06 |
| opus_128k.opus | 490 | unsupported | |
| opus_speech_24k.opus | 853 | unsupported | |
| ac3.ac3 | 1363 | unsupported | |
| eac3.eac3 | 1343 | unsupported | |
| adx.adx | 2423 | unsupported | |
| g722.wav | 1726 | unsupported | |
| sbc.sbc | 492 | unsupported | |
| nellymoser.flv | 1757 | unsupported | |
| speex_8k.ogg | 3483 | unsupported | |
| speex_32k.ogg | 1311 | unsupported | |
| musepack_8.mpc | 1321 | unsupported | |
