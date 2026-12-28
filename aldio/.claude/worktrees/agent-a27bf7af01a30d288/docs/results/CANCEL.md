# Stopping

Written by `just cancel`: files of more than 800 MB, healthy and damaged, on which every operation is stopped from another thread. All times are in milliseconds.

- "longest gap": the longest time between two looks at the flag over a whole run, so the worst delay for a stop at any moment. It includes the way to the first look and from the last one to the end.
- "own", behind both kinds of delay: the same without the time in which the thread was ready to run while other programs had all processors, which no library can shorten.
- "read": the slowest single read of the disk in the same run, for which a stopped operation does not wait. Repairs and tags open the file themselves, so it is not known for them.
- "stops": the longest time from setting the flag to the return of the function, of real stops at 3 moments, with everything that is cleaned up. "-" when the operation is too short to be stopped.
- "pause": the longest time in which the progress did not move.

Damaged files have 12 wrong places of 64 bytes. Those called "cut" also miss the last tenth, which holds the description of an M4A. All of them have the picture that was written into the healthy file. What works on the sound of damaged files as "read" does is only measured on healthy ones.

The longest delay by 'own' is 40.0 ms (analyze, aac.mkv, healthy). 0 of 315 operations took more than 50 ms.

| file | state | operation | result | seconds | longest gap | own | read | stops | own | pause |
|---|---|---|---|---|---|---|---|---|---|---|
| pcm.wav, 814 MB | healthy | probe |  | 0.0 | 3.8 | 2.2 | 3.8 | 1.4 | 0.0 | 0 |
| pcm.wav, 814 MB | healthy | read |  | 2.3 | 6.7 | 5.1 | 6.7 | 3.6 | 3.0 | 7 |
| pcm.wav, 814 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 15.3 | 19.8 | 5.3 | 446.2 | 0.0 | 0.0 | 446 |
| pcm.wav, 814 MB | healthy | check | intact | 12.7 | 8.3 | 5.2 | 1048.4 | 0.0 | 0.0 | 1048 |
| pcm.wav, 814 MB | healthy | hash coded |  | 2.1 | 4.1 | 3.5 | 4.1 | 1.0 | 0.0 | 4 |
| pcm.wav, 814 MB | healthy | hash decoded |  | 3.5 | 3.7 | 2.8 | 3.6 | 2.5 | 2.5 | 4 |
| pcm.wav, 814 MB | healthy | fingerprint |  | 4.2 | 4.3 | 3.5 | 4.2 | 0.1 | 0.1 | 4 |
| pcm.wav, 814 MB | healthy | analyze |  | 14.7 | 5.9 | 3.7 | 3.9 | 0.3 | 0.3 | 6 |
| pcm.wav, 814 MB | healthy | read tags |  | 0.0 | 0.1 | 0.0 | 0.1 | - | - | 0 |
| pcm.wav, 814 MB | healthy | repair | intact | 1.4 | 4.0 | 1.9 | 0.0 | 0.0 | 0.0 | 4 |
| pcm.wav, 814 MB | healthy | cut |  | 0.7 | 5.1 | 5.1 | 0.0 | 0.8 | 0.1 | 6 |
| pcm.wav, 814 MB | healthy | write tags |  | 22.1 | 19.1 | 5.8 | 0.0 | 5.8 | 5.0 | 3 |
| pcm.wav, 823 MB | damaged | probe |  | 0.0 | 2.9 | 2.2 | 2.9 | 0.9 | 0.0 | 0 |
| pcm.wav, 823 MB | damaged | read |  | 2.6 | 6.0 | 5.1 | 10.0 | 0.2 | 0.2 | 10 |
| pcm.wav, 823 MB | damaged | check | intact | 2.0 | 3.9 | 3.6 | 3.9 | 0.4 | 0.2 | 24 |
| pcm.wav, 823 MB | damaged | hash coded |  | 2.3 | 4.1 | 3.2 | 4.1 | 3.4 | 0.0 | 4 |
| pcm.wav, 823 MB | damaged | read tags |  | 0.0 | 1.5 | 1.5 | 0.2 | 1.1 | 1.1 | 0 |
| pcm.wav, 823 MB | damaged | repair | intact | 2.5 | 4.6 | 3.7 | 0.0 | 0.0 | 0.0 | 8 |
| pcm.wav, 741 MB | cut | probe |  | 0.0 | 2.6 | 0.8 | 2.6 | 0.0 | 0.0 | 0 |
| pcm.wav, 741 MB | cut | read |  | 1.7 | 5.0 | 1.5 | 3.9 | 1.4 | 0.5 | 5 |
| pcm.wav, 741 MB | cut | check | damaged | 1.8 | 5.0 | 2.7 | 4.0 | 0.2 | 0.1 | 5 |
| pcm.wav, 741 MB | cut | hash coded |  | 2.3 | 4.7 | 2.0 | 4.7 | 0.2 | 0.1 | 5 |
| pcm.wav, 741 MB | cut | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| pcm.wav, 741 MB | cut | repair | repaired | 3.9 | 9.0 | 3.7 | 0.0 | 2.1 | 1.3 | 7 |
| flac.flac, 809 MB | healthy | probe |  | 0.1 | 5.1 | 5.1 | 57.8 | - | - | 0 |
| flac.flac, 809 MB | healthy | read |  | 7.9 | 8.7 | 5.2 | 21.1 | 0.2 | 0.2 | 21 |
| flac.flac, 809 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 2.6 | 6.5 | 2.2 | 6.4 | 3.8 | 0.1 | 7 |
| flac.flac, 809 MB | healthy | check | intact | 10.1 | 12.2 | 0.3 | 4.4 | 0.1 | 0.1 | 12 |
| flac.flac, 809 MB | healthy | hash coded |  | 13.0 | 9.2 | 5.2 | 673.5 | 0.0 | 0.0 | 674 |
| flac.flac, 809 MB | healthy | hash decoded |  | 9.8 | 4.2 | 2.3 | 4.2 | 0.2 | 0.1 | 4 |
| flac.flac, 809 MB | healthy | fingerprint |  | 10.3 | 12.2 | 5.1 | 8.8 | 0.1 | 0.1 | 12 |
| flac.flac, 809 MB | healthy | analyze |  | 38.5 | 14.6 | 5.9 | 3.9 | 0.6 | 0.6 | 15 |
| flac.flac, 809 MB | healthy | read tags |  | 0.0 | 0.2 | 0.0 | 0.1 | - | - | 0 |
| flac.flac, 809 MB | healthy | repair | intact | 15.6 | 26.2 | 0.3 | 0.0 | 0.3 | 0.1 | 26 |
| flac.flac, 809 MB | healthy | cut |  | 13.3 | 8.2 | 5.1 | 0.0 | 4.0 | 0.1 | 8 |
| flac.flac, 809 MB | healthy | write tags |  | 9.9 | 10.4 | 5.7 | 0.0 | 18.1 | 18.1 | 5 |
| flac.flac, 818 MB | damaged | probe |  | 0.0 | 2.0 | 2.0 | 2.0 | 0.1 | 0.1 | 0 |
| flac.flac, 818 MB | damaged | read |  | 10.6 | 15.1 | 5.1 | 67.0 | 0.2 | 0.2 | 67 |
| flac.flac, 818 MB | damaged | check | damaged | 5.8 | 10.1 | 1.9 | 8.8 | 1.1 | 0.1 | 18 |
| flac.flac, 818 MB | damaged | hash coded |  | 3.2 | 5.1 | 5.1 | 6.7 | 0.1 | 0.0 | 7 |
| flac.flac, 818 MB | damaged | read tags |  | 0.1 | 5.1 | 5.1 | 6.3 | 0.1 | 0.1 | 0 |
| flac.flac, 818 MB | damaged | repair | repaired | 38.4 | 8.2 | 5.1 | 0.0 | 16.1 | 16.0 | 179 |
| flac.flac, 736 MB | cut | probe |  | 0.0 | 3.6 | 0.4 | 3.6 | 0.7 | 0.4 | 0 |
| flac.flac, 736 MB | cut | read |  | 18.1 | 10.7 | 5.3 | 754.3 | 0.2 | 0.1 | 754 |
| flac.flac, 736 MB | cut | check | damaged | 4.6 | 9.1 | 5.2 | 8.4 | 0.2 | 0.1 | 22 |
| flac.flac, 736 MB | cut | hash coded |  | 3.4 | 5.1 | 2.6 | 3.9 | 0.2 | 0.0 | 5 |
| flac.flac, 736 MB | cut | read tags |  | 0.0 | 1.7 | 1.7 | 0.2 | 1.2 | 1.1 | 0 |
| flac.flac, 736 MB | cut | repair | repaired | 28.6 | 5.1 | 3.4 | 0.0 | 4.0 | 0.1 | 13 |
| mp3.mp3, 804 MB | healthy | probe |  | 0.0 | 5.1 | 5.1 | 16.8 | 1.0 | 0.0 | 0 |
| mp3.mp3, 804 MB | healthy | read |  | 37.8 | 18.1 | 5.2 | 1084.1 | 3.4 | 3.4 | 1084 |
| mp3.mp3, 804 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 7.2 | 11.1 | 1.1 | 4.6 | 4.7 | 0.1 | 11 |
| mp3.mp3, 804 MB | healthy | check | intact | 42.1 | 14.1 | 5.1 | 373.8 | 0.7 | 0.1 | 374 |
| mp3.mp3, 804 MB | healthy | hash coded |  | 9.6 | 6.8 | 5.1 | 6.7 | 1.7 | 0.0 | 17 |
| mp3.mp3, 804 MB | healthy | hash decoded |  | 64.4 | 21.8 | 5.1 | 784.6 | 0.1 | 0.1 | 785 |
| mp3.mp3, 804 MB | healthy | fingerprint |  | 56.3 | 9.3 | 5.1 | 107.7 | 0.1 | 0.1 | 108 |
| mp3.mp3, 804 MB | healthy | analyze |  | 120.7 | 18.6 | 15.7 | 1035.2 | 0.2 | 0.2 | 1035 |
| mp3.mp3, 804 MB | healthy | read tags |  | 0.0 | 0.1 | 0.0 | 0.1 | - | - | 0 |
| mp3.mp3, 804 MB | healthy | repair | intact | 47.4 | 17.1 | 5.1 | 0.0 | 3.2 | 0.1 | 17 |
| mp3.mp3, 804 MB | healthy | cut |  | 11.7 | 11.1 | 5.1 | 0.0 | 16.0 | 15.0 | 54 |
| mp3.mp3, 804 MB | healthy | write tags |  | 14.7 | 14.0 | 5.2 | 0.0 | 26.0 | 23.4 | 23 |
| mp3.mp3, 812 MB | damaged | probe |  | 0.0 | 1.7 | 1.0 | 1.7 | 3.1 | 0.0 | 0 |
| mp3.mp3, 812 MB | damaged | read |  | 82.5 | 44.1 | 5.1 | 1018.4 | 7.7 | 0.2 | 1018 |
| mp3.mp3, 812 MB | damaged | check | damaged | 55.4 | 26.1 | 6.0 | 24.0 | 0.1 | 0.1 | 48 |
| mp3.mp3, 812 MB | damaged | hash coded |  | 16.6 | 38.0 | 13.1 | 37.5 | 1.5 | 0.5 | 79 |
| mp3.mp3, 812 MB | damaged | read tags |  | 0.1 | 5.1 | 5.0 | 6.5 | 1.1 | 0.0 | 0 |
| mp3.mp3, 812 MB | damaged | repair | repaired | 215.7 | 148.1 | 5.3 | 0.0 | 5.0 | 2.1 | 5820 |
| mp3.mp3, 731 MB | cut | probe |  | 0.0 | 3.0 | 2.9 | 3.0 | - | - | 0 |
| mp3.mp3, 731 MB | cut | read |  | 64.6 | 33.1 | 0.4 | 16.4 | 3.2 | 0.3 | 33 |
| mp3.mp3, 731 MB | cut | check | damaged | 57.4 | 18.1 | 0.6 | 14.7 | 6.1 | 0.1 | 18 |
| mp3.mp3, 731 MB | cut | hash coded |  | 16.0 | 32.4 | 3.8 | 12.0 | 0.0 | 0.0 | 21 |
| mp3.mp3, 731 MB | cut | read tags |  | 0.1 | 4.0 | 2.4 | 3.9 | 3.4 | 1.7 | 0 |
| mp3.mp3, 731 MB | cut | repair | repaired | 147.2 | 61.1 | 5.2 | 0.0 | 17.1 | 0.1 | 2831 |
| aac.m4a, 802 MB | healthy | probe |  | 0.0 | 1.9 | 1.9 | 1.9 | 3.2 | 0.2 | 0 |
| aac.m4a, 802 MB | healthy | read |  | 35.2 | 15.1 | 1.2 | 3.8 | 1.7 | 1.7 | 20 |
| aac.m4a, 802 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 5.0 | 4.3 | 4.3 | 2.2 | 4.5 | 0.1 | 20 |
| aac.m4a, 802 MB | healthy | check | intact | 36.5 | 14.1 | 5.1 | 341.5 | 1.5 | 0.0 | 342 |
| aac.m4a, 802 MB | healthy | hash coded |  | 10.8 | 10.4 | 5.1 | 91.7 | 0.0 | 0.0 | 92 |
| aac.m4a, 802 MB | healthy | hash decoded |  | 75.8 | 12.1 | 5.1 | 281.7 | 0.1 | 0.1 | 282 |
| aac.m4a, 802 MB | healthy | fingerprint |  | 62.8 | 8.2 | 5.2 | 408.0 | 0.1 | 0.1 | 408 |
| aac.m4a, 802 MB | healthy | analyze |  | 155.2 | 31.1 | 30.9 | 4.0 | 0.2 | 0.1 | 13 |
| aac.m4a, 802 MB | healthy | read tags |  | 0.0 | 1.0 | 0.4 | 1.0 | 0.9 | 0.9 | 0 |
| aac.m4a, 802 MB | healthy | repair | intact | 60.5 | 36.0 | 5.1 | 0.0 | 1.0 | 0.1 | 842 |
| aac.m4a, 802 MB | healthy | cut | sound is missing here, a repair can fill the gap at byte 3322935 (120.024 s) | 0.1 | 8.2 | 6.6 | 0.0 | 0.4 | 0.0 | 93 |
| aac.m4a, 802 MB | healthy | write tags |  | 14.2 | 14.9 | 8.3 | 0.0 | 26.8 | 19.3 | 51 |
| aac.m4a, 810 MB | damaged | probe |  | 0.0 | 3.3 | 1.9 | 1.5 | 0.1 | 0.0 | 0 |
| aac.m4a, 810 MB | damaged | read |  | 46.0 | 27.3 | 1.1 | 17.1 | 1.5 | 1.5 | 25 |
| aac.m4a, 810 MB | damaged | check | damaged | 44.0 | 24.1 | 5.3 | 21.7 | 5.7 | 0.1 | 259 |
| aac.m4a, 810 MB | damaged | hash coded |  | 14.7 | 20.0 | 5.1 | 13.0 | 2.0 | 0.0 | 15 |
| aac.m4a, 810 MB | damaged | read tags |  | 0.1 | 5.1 | 5.1 | 8.3 | 0.5 | 0.5 | 0 |
| aac.m4a, 810 MB | damaged | repair | repaired | 203.9 | 126.1 | 5.8 | 0.0 | 2.1 | 0.1 | 9432 |
| aac.m4a, 729 MB | cut | probe | the description of the sound (moov) is missing at byte 729623703 | 0.0 | 2.9 | 1.2 | 2.9 | 1.2 | 0.2 | 0 |
| aac.m4a, 729 MB | cut | read | the description of the sound (moov) is missing at byte 729623703 | 0.0 | 3.8 | 0.3 | 3.8 | 3.6 | 0.0 | 0 |
| aac.m4a, 729 MB | cut | check | damaged | 0.0 | 0.2 | 0.2 | 0.2 | 1.4 | 0.5 | 0 |
| aac.m4a, 729 MB | cut | hash coded | the description of the sound (moov) is missing at byte 729623703 | 0.0 | 2.1 | 0.2 | 2.1 | 1.3 | 0.0 | 0 |
| aac.m4a, 729 MB | cut | read tags | the description of the sound (moov) is missing at byte 729623703 | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| aac.m4a, 729 MB | cut | repair | repaired | 154.2 | 71.4 | 28.7 | 0.0 | 21.2 | 5.9 | 53982 |
| alac.m4a, 814 MB | healthy | probe |  | 0.0 | 5.1 | 5.1 | 18.8 | 0.8 | 0.8 | 0 |
| alac.m4a, 814 MB | healthy | read |  | 36.4 | 12.2 | 5.7 | 1729.8 | 0.5 | 0.4 | 1730 |
| alac.m4a, 814 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 20.8 | 9.3 | 5.5 | 1754.5 | 0.3 | 0.3 | 1755 |
| alac.m4a, 814 MB | healthy | check | intact | 24.0 | 33.1 | 5.4 | 545.8 | 3.3 | 0.3 | 546 |
| alac.m4a, 814 MB | healthy | hash coded |  | 2.6 | 4.8 | 0.8 | 4.8 | 0.1 | 0.0 | 5 |
| alac.m4a, 814 MB | healthy | hash decoded |  | 25.9 | 23.9 | 5.5 | 66.2 | 0.4 | 0.4 | 67 |
| alac.m4a, 814 MB | healthy | fingerprint |  | 32.0 | 31.0 | 5.6 | 14.3 | 2.3 | 2.3 | 31 |
| alac.m4a, 814 MB | healthy | analyze |  | 38.1 | 13.4 | 5.7 | 718.5 | 0.6 | 0.6 | 719 |
| alac.m4a, 814 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| alac.m4a, 814 MB | healthy | repair | intact | 19.8 | 17.2 | 5.5 | 0.0 | 1.0 | 0.9 | 29 |
| alac.m4a, 814 MB | healthy | cut |  | 6.8 | 8.9 | 5.1 | 0.0 | 2.5 | 0.6 | 126 |
| alac.m4a, 814 MB | healthy | write tags |  | 16.7 | 16.8 | 6.0 | 0.0 | 3.6 | 3.6 | 8 |
| alac.m4a, 822 MB | damaged | probe |  | 0.0 | 3.7 | 3.7 | 3.7 | 2.1 | 0.0 | 0 |
| alac.m4a, 822 MB | damaged | read |  | 23.3 | 12.4 | 5.4 | 273.4 | 3.1 | 0.5 | 274 |
| alac.m4a, 822 MB | damaged | check | intact | 18.9 | 14.3 | 5.2 | 17.9 | 0.7 | 0.3 | 23 |
| alac.m4a, 822 MB | damaged | hash coded |  | 2.7 | 6.2 | 5.1 | 14.6 | 0.1 | 0.1 | 15 |
| alac.m4a, 822 MB | damaged | read tags |  | 0.3 | 6.0 | 5.1 | 21.7 | 3.4 | 0.2 | 0 |
| alac.m4a, 822 MB | damaged | repair | intact | 23.3 | 6.3 | 2.4 | 0.0 | 0.4 | 0.1 | 60 |
| alac.m4a, 740 MB | cut | probe | the description of the sound (moov) is missing at byte 740240802 | 0.0 | 0.4 | 0.4 | 0.4 | 0.1 | 0.1 | 0 |
| alac.m4a, 740 MB | cut | read | the description of the sound (moov) is missing at byte 740240802 | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| alac.m4a, 740 MB | cut | check | damaged | 0.0 | 0.1 | 0.0 | 0.0 | - | - | 0 |
| alac.m4a, 740 MB | cut | hash coded | the description of the sound (moov) is missing at byte 740240802 | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| alac.m4a, 740 MB | cut | read tags | the description of the sound (moov) is missing at byte 740240802 | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| alac.m4a, 740 MB | cut | repair | repaired | 54.1 | 11.8 | 5.1 | 0.0 | 0.9 | 0.7 | 19147 |
| vorbis.ogg, 804 MB | healthy | probe |  | 0.5 | 7.4 | 5.1 | 523.5 | - | - | 0 |
| vorbis.ogg, 804 MB | healthy | read |  | 33.3 | 11.1 | 8.5 | 45.9 | 5.1 | 5.1 | 170 |
| vorbis.ogg, 804 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 9.8 | 8.4 | 5.2 | 927.5 | 3.5 | 0.1 | 928 |
| vorbis.ogg, 804 MB | healthy | check | intact | 35.2 | 34.4 | 5.1 | 523.0 | 3.1 | 0.1 | 523 |
| vorbis.ogg, 804 MB | healthy | hash coded |  | 7.6 | 11.9 | 5.1 | 62.1 | 0.0 | 0.0 | 62 |
| vorbis.ogg, 804 MB | healthy | hash decoded |  | 63.0 | 16.5 | 1.2 | 7.1 | 0.1 | 0.1 | 17 |
| vorbis.ogg, 804 MB | healthy | fingerprint |  | 47.5 | 10.1 | 5.1 | 10.2 | 0.1 | 0.1 | 10 |
| vorbis.ogg, 804 MB | healthy | analyze |  | 102.2 | 29.1 | 21.2 | 7.1 | 0.2 | 0.1 | 29 |
| vorbis.ogg, 804 MB | healthy | read tags |  | 0.0 | 0.2 | 0.0 | 0.1 | - | - | 0 |
| vorbis.ogg, 804 MB | healthy | repair | intact | 38.4 | 19.7 | 5.1 | 0.0 | 0.1 | 0.1 | 19 |
| vorbis.ogg, 804 MB | healthy | cut |  | 6.5 | 5.0 | 4.0 | 0.0 | 3.0 | 1.2 | 41 |
| vorbis.ogg, 804 MB | healthy | write tags |  | 24.6 | 15.6 | 5.3 | 0.0 | 16.2 | 11.9 | 101 |
| vorbis.ogg, 815 MB | damaged | probe |  | 0.2 | 80.2 | 18.4 | 18.9 | 15.7 | 9.1 | 0 |
| vorbis.ogg, 815 MB | damaged | read |  | 61.8 | 29.3 | 17.4 | 929.3 | 24.1 | 3.5 | 930 |
| vorbis.ogg, 815 MB | damaged | check | damaged | 72.9 | 52.1 | 13.4 | 1065.0 | 4.8 | 4.8 | 1065 |
| vorbis.ogg, 815 MB | damaged | hash coded |  | 9.7 | 35.5 | 16.8 | 39.3 | 8.1 | 8.0 | 46 |
| vorbis.ogg, 815 MB | damaged | read tags |  | 0.2 | 9.1 | 0.7 | 1.8 | 1.9 | 0.1 | 0 |
| vorbis.ogg, 815 MB | damaged | repair | repaired | 153.2 | 82.9 | 13.4 | 0.0 | 11.1 | 6.6 | 190 |
| vorbis.ogg, 733 MB | cut | probe |  | 0.1 | 19.4 | 16.4 | 3.4 | 19.1 | 16.9 | 0 |
| vorbis.ogg, 733 MB | cut | read |  | 50.6 | 28.1 | 13.0 | 16.0 | 9.2 | 4.8 | 67 |
| vorbis.ogg, 733 MB | cut | check | damaged | 53.2 | 43.1 | 13.2 | 18.2 | 10.5 | 2.9 | 143 |
| vorbis.ogg, 733 MB | cut | hash coded |  | 13.8 | 24.9 | 13.0 | 18.2 | 21.6 | 4.6 | 82 |
| vorbis.ogg, 733 MB | cut | read tags |  | 0.2 | 8.1 | 1.2 | 2.4 | 0.1 | 0.0 | 0 |
| vorbis.ogg, 733 MB | cut | repair | repaired | 154.8 | 67.1 | 14.2 | 0.0 | 17.0 | 3.4 | 224 |
| flac.mka, 810 MB | healthy | probe |  | 0.0 | 0.5 | 0.5 | 0.5 | - | - | 0 |
| flac.mka, 810 MB | healthy | read |  | 5.8 | 7.1 | 3.8 | 6.8 | 0.2 | 0.2 | 7 |
| flac.mka, 810 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 2.6 | 3.9 | 1.5 | 1.5 | 3.1 | 0.1 | 4 |
| flac.mka, 810 MB | healthy | check | damaged | 15.6 | 10.2 | 3.1 | 9.7 | 0.2 | 0.1 | 10 |
| flac.mka, 810 MB | healthy | hash coded |  | 4.5 | 9.2 | 3.9 | 9.2 | 0.1 | 0.1 | 9 |
| flac.mka, 810 MB | healthy | hash decoded |  | 10.6 | 19.2 | 2.6 | 6.4 | 0.2 | 0.1 | 19 |
| flac.mka, 810 MB | healthy | fingerprint |  | 9.1 | 4.2 | 1.7 | 4.2 | 0.2 | 0.2 | 5 |
| flac.mka, 810 MB | healthy | analyze |  | 29.0 | 10.8 | 5.7 | 3.8 | 3.4 | 0.4 | 11 |
| flac.mka, 810 MB | healthy | read tags |  | 0.0 | 0.3 | 0.1 | 0.3 | 0.8 | 0.0 | 0 |
| flac.mka, 810 MB | healthy | repair | repaired | 32.5 | 16.7 | 4.8 | 0.0 | 1.3 | 0.2 | 233 |
| flac.mka, 810 MB | healthy | cut | unsupported: cutting a stream whose numbered frames have different lengths at byte 13389588 | 0.1 | 2.8 | 2.0 | 0.0 | 0.2 | 0.1 | 42 |
| flac.mka, 810 MB | healthy | write tags | unsupported: writing tags into matroska | 0.0 | 2.6 | 2.3 | 0.0 | 0.4 | 0.0 | 0 |
| flac.mka, 810 MB | damaged | probe |  | 0.0 | 1.6 | 1.0 | 1.6 | 1.8 | 0.9 | 0 |
| flac.mka, 810 MB | damaged | read |  | 5.3 | 4.1 | 2.1 | 4.1 | 0.2 | 0.2 | 6 |
| flac.mka, 810 MB | damaged | check | damaged | 5.1 | 3.9 | 3.4 | 3.9 | 0.2 | 0.2 | 4 |
| flac.mka, 810 MB | damaged | hash coded |  | 2.5 | 4.8 | 3.5 | 4.8 | 2.6 | 0.2 | 5 |
| flac.mka, 810 MB | damaged | read tags |  | 0.0 | 0.1 | 0.0 | 0.1 | - | - | 0 |
| flac.mka, 810 MB | damaged | repair | repaired | 21.2 | 12.3 | 5.2 | 0.0 | 4.0 | 0.3 | 753 |
| flac.mka, 729 MB | cut | probe |  | 0.0 | 2.1 | 2.0 | 2.1 | - | - | 0 |
| flac.mka, 729 MB | cut | read |  | 3.9 | 6.2 | 3.3 | 6.2 | 0.2 | 0.2 | 6 |
| flac.mka, 729 MB | cut | check | damaged | 4.0 | 4.1 | 2.4 | 4.1 | 1.2 | 0.2 | 4 |
| flac.mka, 729 MB | cut | hash coded |  | 2.7 | 3.9 | 1.0 | 3.9 | 0.2 | 0.2 | 14 |
| flac.mka, 729 MB | cut | read tags |  | 0.0 | 0.1 | 0.0 | 0.1 | - | - | 0 |
| flac.mka, 729 MB | cut | repair | repaired | 18.1 | 9.0 | 3.9 | 0.0 | 5.0 | 0.7 | 38 |
| aac.mkv, 801 MB | healthy | probe |  | 0.0 | 0.4 | 0.4 | 0.4 | 0.2 | 0.2 | 0 |
| aac.mkv, 801 MB | healthy | read |  | 38.5 | 10.1 | 3.9 | 5.0 | 0.3 | 0.3 | 15 |
| aac.mkv, 801 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 11.1 | 7.1 | 1.2 | 5.0 | 2.1 | 0.1 | 7 |
| aac.mkv, 801 MB | healthy | check | intact | 50.1 | 19.2 | 5.1 | 9.2 | 1.5 | 0.1 | 20 |
| aac.mkv, 801 MB | healthy | hash coded |  | 37.2 | 26.0 | 5.1 | 269.1 | 2.1 | 0.0 | 269 |
| aac.mkv, 801 MB | healthy | hash decoded |  | 129.9 | 29.2 | 5.2 | 1003.9 | 0.2 | 0.2 | 1004 |
| aac.mkv, 801 MB | healthy | fingerprint |  | 112.9 | 55.9 | 5.1 | 20.1 | 6.2 | 0.3 | 56 |
| aac.mkv, 801 MB | healthy | analyze |  | 232.9 | 84.3 | 40.0 | 134.5 | 2.2 | 0.2 | 135 |
| aac.mkv, 801 MB | healthy | read tags |  | 0.0 | 5.3 | 5.1 | 11.0 | - | - | 0 |
| aac.mkv, 801 MB | healthy | repair | intact | 65.1 | 33.7 | 5.1 | 0.0 | 4.1 | 0.0 | 30 |
| aac.mkv, 801 MB | healthy | cut |  | 16.7 | 6.0 | 5.1 | 0.0 | 5.0 | 0.3 | 1334 |
| aac.mkv, 801 MB | healthy | write tags | unsupported: writing tags into matroska | 0.0 | 15.5 | 12.6 | 0.0 | 0.9 | 0.9 | 0 |
| aac.mkv, 801 MB | damaged | probe |  | 0.0 | 1.4 | 0.7 | 1.4 | 2.1 | 0.3 | 0 |
| aac.mkv, 801 MB | damaged | read |  | 59.8 | 26.1 | 0.8 | 23.0 | 7.8 | 0.2 | 26 |
| aac.mkv, 801 MB | damaged | check | damaged | 50.5 | 11.1 | 0.5 | 10.9 | 0.4 | 0.4 | 11 |
| aac.mkv, 801 MB | damaged | hash coded |  | 17.1 | 6.0 | 1.1 | 4.2 | 0.1 | 0.1 | 7 |
| aac.mkv, 801 MB | damaged | read tags |  | 0.0 | 1.4 | 1.0 | 1.4 | - | - | 0 |
| aac.mkv, 801 MB | damaged | repair | repaired | 247.1 | 79.1 | 5.2 | 0.0 | 0.6 | 0.5 | 183 |
| aac.mkv, 721 MB | cut | probe |  | 0.0 | 3.4 | 1.0 | 3.4 | - | - | 0 |
| aac.mkv, 721 MB | cut | read |  | 156.0 | 56.1 | 5.1 | 39.0 | 1.6 | 0.0 | 56 |
| aac.mkv, 721 MB | cut | check | damaged | 139.1 | 58.0 | 5.1 | 40.1 | 2.4 | 0.0 | 58 |
| aac.mkv, 721 MB | cut | hash coded |  | 17.9 | 11.1 | 1.2 | 7.5 | 0.1 | 0.1 | 15 |
| aac.mkv, 721 MB | cut | read tags |  | 0.0 | 1.3 | 1.2 | 1.3 | - | - | 0 |
| aac.mkv, 721 MB | cut | repair | repaired | 139.5 | 18.0 | 5.1 | 0.0 | 9.4 | 1.5 | 186 |
| aac.ts, 802 MB | healthy | probe |  | 8.3 | 5.2 | 1.1 | 3.7 | 1.4 | 0.0 | 1 |
| aac.ts, 802 MB | healthy | read |  | 57.6 | 12.1 | 5.4 | 4.2 | 3.9 | 0.1 | 10091 |
| aac.ts, 802 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 18.3 | 7.7 | 6.0 | 7.1 | 20.0 | 4.6 | 10567 |
| aac.ts, 802 MB | healthy | check | intact | 83.0 | 19.1 | 10.6 | 18.7 | 2.0 | 0.1 | 16987 |
| aac.ts, 802 MB | healthy | hash coded |  | 38.1 | 48.0 | 11.3 | 36.9 | 4.0 | 0.0 | 15531 |
| aac.ts, 802 MB | healthy | hash decoded |  | 85.9 | 16.0 | 9.9 | 6.0 | 4.7 | 0.1 | 10915 |
| aac.ts, 802 MB | healthy | fingerprint |  | 160.7 | 149.1 | 9.4 | 39.0 | 4.4 | 0.1 | 18067 |
| aac.ts, 802 MB | healthy | analyze |  | 259.7 | 45.9 | 30.8 | 25.9 | 11.0 | 0.1 | 15448 |
| aac.ts, 802 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| aac.ts, 802 MB | healthy | repair | intact | 106.1 | 98.2 | 9.4 | 0.0 | 0.1 | 0.1 | 15598 |
| aac.ts, 802 MB | healthy | cut | unsupported: cutting mpegts | 0.0 | 1.6 | 1.3 | 0.0 | - | - | 0 |
| aac.ts, 802 MB | healthy | write tags | unsupported: writing tags into mpegts | 0.0 | 0.4 | 0.4 | 0.0 | - | - | 0 |
| aac.ts, 802 MB | damaged | probe |  | 10.6 | 5.7 | 2.8 | 4.9 | 10.0 | 0.0 | 5 |
| aac.ts, 802 MB | damaged | read |  | 85.7 | 21.1 | 5.5 | 19.3 | 3.0 | 0.1 | 12710 |
| aac.ts, 802 MB | damaged | check | damaged | 57.5 | 48.3 | 10.2 | 18.1 | 6.4 | 0.1 | 12843 |
| aac.ts, 802 MB | damaged | hash coded |  | 25.3 | 9.8 | 9.5 | 4.1 | 0.0 | 0.0 | 10055 |
| aac.ts, 802 MB | damaged | read tags |  | 0.0 | 3.2 | 3.2 | 3.2 | - | - | 0 |
| aac.ts, 802 MB | damaged | repair | repaired | 503.9 | 57.0 | 6.2 | 0.0 | 10.4 | 0.0 | 45284 |
| aac.ts, 722 MB | cut | probe |  | 17.8 | 16.1 | 5.1 | 12.9 | 0.1 | 0.0 | 6 |
| aac.ts, 722 MB | cut | read |  | 49.8 | 7.1 | 3.2 | 4.6 | 2.6 | 0.1 | 9588 |
| aac.ts, 722 MB | cut | check | damaged | 48.6 | 40.5 | 3.4 | 3.9 | 4.0 | 0.1 | 8785 |
| aac.ts, 722 MB | cut | hash coded |  | 38.5 | 15.0 | 4.5 | 12.6 | 4.2 | 0.1 | 16579 |
| aac.ts, 722 MB | cut | read tags |  | 0.0 | 1.0 | 1.0 | 1.0 | - | - | 0 |
| aac.ts, 722 MB | cut | repair | repaired | 153.9 | 8.0 | 5.1 | 0.0 | 4.9 | 0.1 | 17190 |
| mp3.flv, 804 MB | healthy | probe |  | 5.2 | 16.1 | 16.1 | 4.6 | 0.0 | 0.0 | 11 |
| mp3.flv, 804 MB | healthy | read |  | 70.5 | 27.1 | 19.1 | 427.2 | 6.8 | 3.6 | 427 |
| mp3.flv, 804 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 17.6 | 18.3 | 18.2 | 12.6 | 27.1 | 3.6 | 42 |
| mp3.flv, 804 MB | healthy | check | intact | 68.3 | 72.3 | 19.2 | 20.7 | 10.9 | 4.9 | 168 |
| mp3.flv, 804 MB | healthy | hash coded |  | 10.2 | 12.0 | 12.0 | 6.9 | 5.1 | 5.1 | 25 |
| mp3.flv, 804 MB | healthy | hash decoded |  | 87.4 | 23.2 | 18.0 | 10.6 | 13.2 | 4.2 | 55 |
| mp3.flv, 804 MB | healthy | fingerprint |  | 139.3 | 109.1 | 18.4 | 59.5 | 11.0 | 3.5 | 226 |
| mp3.flv, 804 MB | healthy | analyze |  | 230.2 | 36.5 | 19.2 | 24.0 | 4.2 | 4.1 | 55 |
| mp3.flv, 804 MB | healthy | read tags |  | 0.0 | 1.7 | 1.3 | 1.7 | 1.8 | 1.1 | 0 |
| mp3.flv, 804 MB | healthy | repair | intact | 86.6 | 60.1 | 15.4 | 0.0 | 38.1 | 4.7 | 60 |
| mp3.flv, 804 MB | healthy | cut | unsupported: cutting flv | 0.0 | 1.1 | 0.9 | 0.0 | 4.1 | 0.6 | 0 |
| mp3.flv, 804 MB | healthy | write tags | unsupported: writing tags into flv | 0.0 | 0.5 | 0.5 | 0.0 | 0.9 | 0.0 | 0 |
| mp3.flv, 804 MB | damaged | probe |  | 4.7 | 16.7 | 16.7 | 4.1 | 0.0 | 0.0 | 5 |
| mp3.flv, 804 MB | damaged | read |  | 48.1 | 23.3 | 14.3 | 4.7 | 3.9 | 3.8 | 46 |
| mp3.flv, 804 MB | damaged | check | damaged | 60.4 | 24.1 | 9.2 | 11.0 | 51.1 | 4.9 | 31 |
| mp3.flv, 804 MB | damaged | hash coded |  | 55.4 | 141.9 | 15.9 | 50.2 | 0.0 | 0.0 | 320 |
| mp3.flv, 804 MB | damaged | read tags |  | 0.0 | 1.9 | 1.9 | 1.9 | - | - | 0 |
| mp3.flv, 804 MB | damaged | repair | repaired | 157.8 | 52.8 | 18.4 | 0.0 | 10.1 | 5.0 | 5020 |
| mp3.flv, 724 MB | cut | probe |  | 17.0 | 43.4 | 17.1 | 43.4 | 0.4 | 0.0 | 43 |
| mp3.flv, 724 MB | cut | read |  | 152.6 | 149.1 | 16.6 | 42.1 | 47.0 | 3.6 | 269 |
| mp3.flv, 724 MB | cut | check | damaged | 116.4 | 78.1 | 14.1 | 43.2 | 3.0 | 3.0 | 224 |
| mp3.flv, 724 MB | cut | hash coded |  | 10.7 | 18.0 | 18.0 | 4.3 | 4.0 | 3.9 | 40 |
| mp3.flv, 724 MB | cut | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | 1.0 | 1.0 | 0 |
| mp3.flv, 724 MB | cut | repair | repaired | 192.3 | 82.1 | 14.0 | 0.0 | 8.9 | 4.2 | 5637 |
| fragments.mp4, 806 MB | healthy | probe |  | 1.2 | 5.1 | 5.1 | 6.7 | 0.0 | 0.0 | 0 |
| fragments.mp4, 806 MB | healthy | read |  | 36.8 | 6.8 | 2.7 | 5.0 | 4.0 | 1.6 | 1243 |
| fragments.mp4, 806 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 10.7 | 12.1 | 5.1 | 9.7 | 5.0 | 0.1 | 1612 |
| fragments.mp4, 806 MB | healthy | check | intact | 80.6 | 70.1 | 18.6 | 33.0 | 0.1 | 0.0 | 13016 |
| fragments.mp4, 806 MB | healthy | hash coded |  | 10.6 | 9.5 | 4.0 | 9.5 | 0.0 | 0.0 | 1328 |
| fragments.mp4, 806 MB | healthy | hash decoded |  | 83.0 | 51.1 | 3.7 | 17.7 | 19.0 | 0.0 | 920 |
| fragments.mp4, 806 MB | healthy | fingerprint |  | 100.3 | 70.6 | 10.9 | 45.7 | 0.1 | 0.0 | 9621 |
| fragments.mp4, 806 MB | healthy | analyze |  | 402.1 | 144.4 | 36.9 | 98.9 | 7.2 | 0.1 | 1300 |
| fragments.mp4, 806 MB | healthy | read tags |  | 0.4 | 3.7 | 2.8 | 3.7 | 0.2 | 0.2 | 0 |
| fragments.mp4, 806 MB | healthy | repair | intact | 40.7 | 10.1 | 3.8 | 0.0 | 2.0 | 0.1 | 1570 |
| fragments.mp4, 806 MB | healthy | cut | sound is missing here, a repair can fill the gap at byte 3358415 (120.047 s) | 2.8 | 4.0 | 3.8 | 0.0 | 2.7 | 0.0 | 2737 |
| fragments.mp4, 806 MB | healthy | write tags | unsupported: longer tags in MP4 with fragments | 0.4 | 3.4 | 1.9 | 0.0 | 0.0 | 0.0 | 0 |
| fragments.mp4, 806 MB | damaged | probe |  | 1.2 | 3.7 | 3.6 | 3.7 | 0.1 | 0.1 | 0 |
| fragments.mp4, 806 MB | damaged | read |  | 102.6 | 79.1 | 5.1 | 110.7 | 4.0 | 2.1 | 1212 |
| fragments.mp4, 806 MB | damaged | check | damaged | 38.9 | 10.1 | 3.0 | 4.6 | 1.5 | 1.4 | 1647 |
| fragments.mp4, 806 MB | damaged | hash coded |  | 11.4 | 5.2 | 3.6 | 4.8 | 1.4 | 1.2 | 2429 |
| fragments.mp4, 806 MB | damaged | read tags |  | 0.3 | 3.7 | 3.5 | 3.7 | 0.0 | 0.0 | 0 |
| fragments.mp4, 806 MB | damaged | repair | repaired | 129.4 | 60.8 | 6.2 | 0.0 | 2.2 | 2.1 | 2735 |
| fragments.mp4, 725 MB | cut | probe |  | 1.3 | 4.8 | 2.8 | 4.7 | 0.1 | 0.1 | 0 |
| fragments.mp4, 725 MB | cut | read |  | 38.4 | 6.1 | 3.1 | 4.0 | 0.8 | 0.8 | 1089 |
| fragments.mp4, 725 MB | cut | check | damaged | 30.0 | 14.1 | 2.9 | 3.4 | 0.1 | 0.1 | 1227 |
| fragments.mp4, 725 MB | cut | hash coded |  | 8.8 | 7.9 | 5.1 | 12.8 | 0.1 | 0.1 | 1200 |
| fragments.mp4, 725 MB | cut | read tags |  | 0.3 | 3.0 | 2.0 | 3.0 | 0.0 | 0.0 | 0 |
| fragments.mp4, 725 MB | cut | repair | repaired | 153.5 | 14.1 | 10.0 | 0.0 | 3.1 | 3.0 | 18076 |
| wavpack.wv, 812 MB | healthy | probe |  | 0.4 | 1.2 | 1.2 | 1.2 | 0.1 | 0.1 | 3 |
| wavpack.wv, 812 MB | healthy | read |  | 29.1 | 17.5 | 3.8 | 12.2 | 8.7 | 2.0 | 18 |
| wavpack.wv, 812 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 36.1 | 80.8 | 13.0 | 34.7 | 2.4 | 2.3 | 81 |
| wavpack.wv, 812 MB | healthy | check | intact | 17.4 | 6.8 | 3.4 | 3.9 | 1.0 | 0.9 | 7 |
| wavpack.wv, 812 MB | healthy | hash coded |  | 2.2 | 4.0 | 2.2 | 4.0 | 0.1 | 0.1 | 4 |
| wavpack.wv, 812 MB | healthy | hash decoded |  | 24.1 | 28.2 | 2.8 | 4.2 | 1.1 | 1.1 | 11 |
| wavpack.wv, 812 MB | healthy | fingerprint |  | 18.4 | 25.7 | 4.1 | 5.8 | 4.4 | 1.5 | 28 |
| wavpack.wv, 812 MB | healthy | analyze |  | 45.5 | 24.7 | 5.3 | 6.1 | 10.7 | 1.6 | 25 |
| wavpack.wv, 812 MB | healthy | read tags |  | 0.0 | 0.1 | 0.0 | 0.1 | 0.1 | 0.0 | 0 |
| wavpack.wv, 812 MB | healthy | repair | intact | 37.0 | 94.9 | 6.2 | 0.0 | 25.5 | 0.0 | 95 |
| wavpack.wv, 812 MB | healthy | cut |  | 6.2 | 31.0 | 5.1 | 0.0 | 9.2 | 1.7 | 46 |
| wavpack.wv, 812 MB | healthy | write tags |  | 9.8 | 20.0 | 7.2 | 0.0 | 5.1 | 5.1 | 24 |
| wavpack.wv, 820 MB | damaged | probe |  | 0.3 | 6.7 | 3.0 | 6.7 | 0.1 | 0.1 | 7 |
| wavpack.wv, 820 MB | damaged | read |  | 19.6 | 17.9 | 3.8 | 12.3 | 1.4 | 1.4 | 18 |
| wavpack.wv, 820 MB | damaged | check | damaged | 21.8 | 11.0 | 2.7 | 5.0 | 1.1 | 1.0 | 11 |
| wavpack.wv, 820 MB | damaged | hash coded |  | 2.3 | 5.0 | 1.1 | 5.0 | 0.2 | 0.2 | 5 |
| wavpack.wv, 820 MB | damaged | read tags |  | 0.0 | 2.2 | 2.1 | 0.3 | 1.7 | 1.7 | 0 |
| wavpack.wv, 820 MB | damaged | repair | repaired | 57.6 | 22.1 | 5.3 | 0.0 | 6.2 | 1.4 | 305 |
| wavpack.wv, 738 MB | cut | probe |  | 0.4 | 6.7 | 5.1 | 9.5 | 0.8 | 0.1 | 10 |
| wavpack.wv, 738 MB | cut | read |  | 37.3 | 32.1 | 3.9 | 18.4 | 19.3 | 1.0 | 32 |
| wavpack.wv, 738 MB | cut | check | damaged | 46.0 | 53.5 | 5.1 | 32.4 | 12.3 | 1.5 | 54 |
| wavpack.wv, 738 MB | cut | hash coded |  | 12.1 | 49.6 | 11.6 | 28.3 | 3.5 | 1.4 | 50 |
| wavpack.wv, 738 MB | cut | read tags |  | 0.0 | 0.2 | 0.0 | 0.2 | 0.1 | 0.0 | 0 |
| wavpack.wv, 738 MB | cut | repair | repaired | 181.6 | 58.6 | 9.6 | 0.0 | 11.3 | 2.0 | 1144 |
| ac3.ac3, 806 MB | healthy | probe |  | 1.0 | 3.9 | 2.8 | 3.9 | 0.4 | 0.1 | 0 |
| ac3.ac3, 806 MB | healthy | read |  | 18.0 | 10.9 | 2.2 | 8.0 | 1.7 | 0.3 | 849 |
| ac3.ac3, 806 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 12.5 | 11.3 | 2.4 | 5.3 | 0.1 | 0.1 | 1127 |
| ac3.ac3, 806 MB | healthy | check | intact | 35.1 | 24.1 | 3.9 | 13.5 | 2.1 | 0.0 | 1565 |
| ac3.ac3, 806 MB | healthy | hash coded |  | 28.6 | 90.4 | 14.8 | 90.4 | 5.0 | 3.2 | 3464 |
| ac3.ac3, 806 MB | healthy | hash decoded |  | 26.9 | 39.1 | 4.1 | 21.0 | 0.1 | 0.0 | 2859 |
| ac3.ac3, 806 MB | healthy | fingerprint |  | 23.6 | 6.1 | 1.6 | 3.8 | 0.1 | 0.1 | 803 |
| ac3.ac3, 806 MB | healthy | analyze |  | 41.5 | 16.5 | 7.7 | 16.5 | 0.2 | 0.1 | 850 |
| ac3.ac3, 806 MB | healthy | read tags |  | 0.0 | 0.1 | 0.0 | 0.1 | - | - | 0 |
| ac3.ac3, 806 MB | healthy | repair | intact | 15.4 | 11.1 | 3.1 | 0.0 | 5.4 | 0.1 | 1024 |
| ac3.ac3, 806 MB | healthy | cut |  | 6.7 | 11.3 | 5.1 | 0.0 | 0.2 | 0.1 | 1108 |
| ac3.ac3, 806 MB | healthy | write tags |  | 15.5 | 17.0 | 5.1 | 0.0 | 13.0 | 5.7 | 37 |
| ac3.ac3, 814 MB | damaged | probe |  | 20.2 | 35.5 | 18.9 | 429.9 | 0.2 | 0.0 | 0 |
| ac3.ac3, 814 MB | damaged | read |  | 41.2 | 37.3 | 5.1 | 37.3 | 12.2 | 0.1 | 5441 |
| ac3.ac3, 814 MB | damaged | check | damaged | 56.4 | 48.8 | 5.1 | 48.4 | 4.4 | 0.1 | 5105 |
| ac3.ac3, 814 MB | damaged | hash coded |  | 21.7 | 40.6 | 5.1 | 40.6 | 1.0 | 0.0 | 5987 |
| ac3.ac3, 814 MB | damaged | read tags |  | 0.1 | 11.2 | 3.5 | 5.7 | 4.9 | 1.2 | 0 |
| ac3.ac3, 814 MB | damaged | repair | repaired | 168.7 | 55.1 | 5.1 | 0.0 | 13.1 | 4.2 | 6246 |
| ac3.ac3, 733 MB | cut | probe |  | 1.2 | 3.8 | 2.9 | 3.8 | 1.1 | 0.2 | 0 |
| ac3.ac3, 733 MB | cut | read |  | 16.0 | 5.8 | 5.1 | 6.9 | 0.3 | 0.3 | 1333 |
| ac3.ac3, 733 MB | cut | check | damaged | 10.4 | 3.7 | 2.5 | 3.7 | 0.1 | 0.0 | 875 |
| ac3.ac3, 733 MB | cut | hash coded |  | 5.1 | 4.6 | 4.6 | 4.6 | 0.2 | 0.0 | 884 |
| ac3.ac3, 733 MB | cut | read tags |  | 0.0 | 4.2 | 2.5 | 2.9 | 5.1 | 1.6 | 0 |
| ac3.ac3, 733 MB | cut | repair | repaired | 52.0 | 19.6 | 5.1 | 0.0 | 17.2 | 16.9 | 1211 |
| fingerprints | made up | compare |  | 0.3 | 4.4 | 2.7 | 0.0 | 1.7 | 1.7 | 208 |
| fingerprints | made up | index |  | 2.0 | 15.0 | 15.0 | 0.0 | 3.6 | 3.5 | 146 |
| fingerprints | made up | similar |  | 151.2 | 53.1 | 33.9 | 0.0 | 4.4 | 0.8 | 9311 |
