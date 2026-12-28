# Stopping

Written by `just cancel`: files of more than 800 MB (Speex and Nellymoser 100 MB, which is hours of sound), healthy and damaged, on which every operation is stopped from another thread. All times are in milliseconds.

- "longest gap": the longest time between two looks at the flag over a whole run, so the worst delay for a stop at any moment. It includes the way to the first look and from the last one to the end.
- "own", behind both kinds of delay: the same without the time in which the thread was ready to run while other programs had all processors, which no library can shorten.
- "read": the slowest single read of the disk in the same run, for which a stopped operation does not wait. Repairs and tags open the file themselves, so it is not known for them.
- "stops": the longest time from setting the flag to the return of the function, of real stops at 3 moments, with everything that is cleaned up. "-" when the operation is too short to be stopped.
- "pause": the longest time in which the progress did not move.

Damaged files have 12 wrong places of 64 bytes. Those called "cut" also miss the last tenth, which holds the description of an M4A. All of them have the picture that was written into the healthy file. What works on the sound of damaged files as "read" does is only measured on healthy ones.

The longest delay by 'own' is 35.8 ms (analyze, aac.m4a, healthy). 0 of 597 operations took more than 50 ms.

| file | state | operation | result | seconds | longest gap | own | read | stops | own | pause |
|---|---|---|---|---|---|---|---|---|---|---|
| pcm.wav, 814 MB | healthy | probe |  | 0.0 | 4.9 | 4.9 | 4.9 | - | - | 0 |
| pcm.wav, 814 MB | healthy | overview |  | 0.0 | 0.0 | 0.0 | 0.0 | - | - | 0 |
| pcm.wav, 814 MB | healthy | read |  | 1.1 | 5.1 | 5.1 | 9.9 | 0.1 | 0.1 | 10 |
| pcm.wav, 814 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 1.0 | 6.8 | 6.8 | 0.7 | 3.8 | 3.8 | 1 |
| pcm.wav, 814 MB | healthy | check | intact | 14.0 | 5.6 | 5.2 | 257.1 | - | - | 257 |
| pcm.wav, 814 MB | healthy | hash coded |  | 1.7 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| pcm.wav, 814 MB | healthy | hash decoded |  | 2.4 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 0 |
| pcm.wav, 814 MB | healthy | fingerprint |  | 2.9 | 3.1 | 2.1 | 3.0 | 0.1 | 0.1 | 3 |
| pcm.wav, 814 MB | healthy | analyze |  | 12.2 | 2.5 | 2.5 | 0.1 | 0.3 | 0.3 | 1 |
| pcm.wav, 814 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| pcm.wav, 814 MB | healthy | repair | intact | 1.0 | 3.5 | 3.5 | 0.0 | 0.1 | 0.0 | 3 |
| pcm.wav, 814 MB | healthy | cut |  | 0.3 | 4.9 | 4.9 | 0.0 | 0.7 | 0.6 | 5 |
| pcm.wav, 814 MB | healthy | write tags |  | 0.5 | 5.6 | 5.6 | 0.0 | - | - | 2 |
| pcm.wav, 826 MB | damaged | probe |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.1 | 0.1 | 0 |
| pcm.wav, 826 MB | damaged | overview |  | 0.0 | 0.5 | 0.5 | 0.3 | 0.1 | 0.1 | 0 |
| pcm.wav, 826 MB | damaged | read |  | 0.7 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| pcm.wav, 826 MB | damaged | check | intact | 0.8 | 0.3 | 0.3 | 0.3 | 0.0 | 0.0 | 2 |
| pcm.wav, 826 MB | damaged | hash coded |  | 1.7 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| pcm.wav, 826 MB | damaged | read tags |  | 0.0 | 1.4 | 1.4 | 0.1 | 1.6 | 1.6 | 0 |
| pcm.wav, 826 MB | damaged | repair | intact | 0.7 | 0.7 | 0.7 | 0.0 | 0.0 | 0.0 | 7 |
| pcm.wav, 743 MB | cut | probe |  | 0.0 | 0.3 | 0.3 | 0.3 | 0.1 | 0.1 | 0 |
| pcm.wav, 743 MB | cut | overview |  | 0.0 | 0.0 | 0.0 | 0.0 | - | - | 0 |
| pcm.wav, 743 MB | cut | read |  | 0.7 | 0.9 | 0.9 | 0.9 | 0.2 | 0.2 | 1 |
| pcm.wav, 743 MB | cut | check | damaged | 0.5 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 0 |
| pcm.wav, 743 MB | cut | hash coded |  | 1.6 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 0 |
| pcm.wav, 743 MB | cut | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| pcm.wav, 743 MB | cut | repair | repaired | 1.3 | 0.9 | 0.9 | 0.0 | 0.3 | 0.3 | 2 |
| flac.flac, 809 MB | healthy | probe |  | 0.1 | 5.1 | 5.1 | 100.6 | - | - | 0 |
| flac.flac, 809 MB | healthy | overview |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.1 | 0.1 | 0 |
| flac.flac, 809 MB | healthy | read |  | 5.7 | 5.2 | 5.2 | 345.9 | 0.1 | 0.1 | 346 |
| flac.flac, 809 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 1.7 | 0.8 | 0.8 | 0.1 | 0.0 | 0.0 | 1 |
| flac.flac, 809 MB | healthy | check | intact | 7.8 | 1.7 | 0.2 | 0.1 | 0.1 | 0.1 | 1 |
| flac.flac, 809 MB | healthy | hash coded |  | 2.4 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| flac.flac, 809 MB | healthy | hash decoded |  | 7.5 | 0.4 | 0.1 | 0.1 | 0.1 | 0.1 | 1 |
| flac.flac, 809 MB | healthy | fingerprint |  | 6.3 | 1.6 | 1.6 | 0.1 | 0.1 | 0.1 | 2 |
| flac.flac, 809 MB | healthy | analyze |  | 22.8 | 3.8 | 3.8 | 0.2 | 0.2 | 0.2 | 10 |
| flac.flac, 809 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| flac.flac, 809 MB | healthy | repair | intact | 7.1 | 0.3 | 0.2 | 0.0 | 0.1 | 0.1 | 0 |
| flac.flac, 809 MB | healthy | cut |  | 9.0 | 3.2 | 1.8 | 0.0 | 0.2 | 0.2 | 4 |
| flac.flac, 809 MB | healthy | write tags |  | 0.5 | 5.2 | 5.2 | 0.0 | 2.5 | 2.5 | 4 |
| flac.flac, 818 MB | damaged | probe |  | 0.0 | 0.3 | 0.3 | 0.3 | 0.1 | 0.1 | 0 |
| flac.flac, 818 MB | damaged | overview |  | 0.0 | 0.5 | 0.5 | 0.2 | 0.1 | 0.1 | 0 |
| flac.flac, 818 MB | damaged | read |  | 3.2 | 1.4 | 1.4 | 1.4 | 0.0 | 0.0 | 1 |
| flac.flac, 818 MB | damaged | check | damaged | 3.8 | 2.5 | 1.7 | 1.9 | 0.0 | 0.0 | 2 |
| flac.flac, 818 MB | damaged | hash coded |  | 2.3 | 2.2 | 2.2 | 2.2 | 0.0 | 0.0 | 2 |
| flac.flac, 818 MB | damaged | read tags |  | 0.0 | 1.1 | 1.1 | 0.1 | 0.7 | 0.7 | 0 |
| flac.flac, 818 MB | damaged | repair | repaired | 21.8 | 3.8 | 1.4 | 0.0 | 4.5 | 1.7 | 6 |
| flac.flac, 736 MB | cut | probe |  | 0.0 | 0.4 | 0.4 | 0.4 | 0.2 | 0.2 | 0 |
| flac.flac, 736 MB | cut | overview |  | 0.0 | 0.9 | 0.7 | 0.8 | 0.2 | 0.2 | 0 |
| flac.flac, 736 MB | cut | read |  | 3.2 | 1.2 | 0.3 | 0.3 | 0.0 | 0.0 | 1 |
| flac.flac, 736 MB | cut | check | damaged | 3.2 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 2 |
| flac.flac, 736 MB | cut | hash coded |  | 2.3 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| flac.flac, 736 MB | cut | read tags |  | 0.0 | 1.8 | 1.8 | 0.3 | 1.6 | 1.6 | 0 |
| flac.flac, 736 MB | cut | repair | repaired | 20.9 | 3.1 | 3.1 | 0.0 | 4.3 | 4.3 | 6 |
| mp3.mp3, 804 MB | healthy | probe |  | 0.0 | 5.1 | 5.1 | 12.5 | - | - | 0 |
| mp3.mp3, 804 MB | healthy | overview |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| mp3.mp3, 804 MB | healthy | read |  | 25.2 | 7.9 | 5.2 | 380.7 | 0.1 | 0.1 | 381 |
| mp3.mp3, 804 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 4.7 | 2.3 | 0.8 | 0.1 | 0.0 | 0.0 | 1 |
| mp3.mp3, 804 MB | healthy | check | intact | 20.6 | 0.9 | 0.1 | 0.2 | 0.1 | 0.0 | 1 |
| mp3.mp3, 804 MB | healthy | hash coded |  | 4.0 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| mp3.mp3, 804 MB | healthy | hash decoded |  | 35.9 | 3.4 | 0.1 | 0.1 | 0.1 | 0.1 | 3 |
| mp3.mp3, 804 MB | healthy | fingerprint |  | 31.9 | 2.4 | 1.4 | 0.2 | 0.1 | 0.1 | 2 |
| mp3.mp3, 804 MB | healthy | analyze |  | 92.4 | 15.8 | 15.6 | 8.4 | 0.1 | 0.1 | 13 |
| mp3.mp3, 804 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| mp3.mp3, 804 MB | healthy | repair | intact | 23.3 | 1.2 | 0.1 | 0.0 | 0.1 | 0.1 | 1 |
| mp3.mp3, 804 MB | healthy | cut |  | 8.4 | 8.1 | 5.2 | 0.0 | 0.2 | 0.2 | 952 |
| mp3.mp3, 804 MB | healthy | write tags |  | 6.3 | 5.5 | 5.5 | 0.0 | 5.7 | 5.1 | 10 |
| mp3.mp3, 812 MB | damaged | probe |  | 0.0 | 0.4 | 0.4 | 0.4 | 0.2 | 0.2 | 0 |
| mp3.mp3, 812 MB | damaged | overview |  | 0.0 | 1.6 | 0.7 | 1.5 | 1.7 | 1.7 | 0 |
| mp3.mp3, 812 MB | damaged | read |  | 22.1 | 4.0 | 0.3 | 0.2 | 0.1 | 0.0 | 4 |
| mp3.mp3, 812 MB | damaged | check | damaged | 25.7 | 4.5 | 0.2 | 1.9 | 0.0 | 0.0 | 4 |
| mp3.mp3, 812 MB | damaged | hash coded |  | 4.0 | 0.2 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| mp3.mp3, 812 MB | damaged | read tags |  | 0.0 | 6.1 | 3.0 | 2.9 | 4.5 | 1.2 | 0 |
| mp3.mp3, 812 MB | damaged | repair | repaired | 116.6 | 27.3 | 2.2 | 0.0 | 0.0 | 0.0 | 1328 |
| mp3.mp3, 731 MB | cut | probe |  | 0.0 | 0.3 | 0.3 | 0.3 | 0.1 | 0.1 | 0 |
| mp3.mp3, 731 MB | cut | overview |  | 0.0 | 0.4 | 0.4 | 0.1 | 0.0 | 0.0 | 0 |
| mp3.mp3, 731 MB | cut | read |  | 19.5 | 3.0 | 0.2 | 0.1 | 0.0 | 0.0 | 3 |
| mp3.mp3, 731 MB | cut | check | damaged | 18.8 | 3.0 | 0.2 | 2.9 | 0.0 | 0.0 | 3 |
| mp3.mp3, 731 MB | cut | hash coded |  | 3.8 | 0.3 | 0.3 | 0.3 | 0.0 | 0.0 | 0 |
| mp3.mp3, 731 MB | cut | read tags |  | 0.0 | 1.6 | 1.6 | 0.1 | 1.0 | 1.0 | 0 |
| mp3.mp3, 731 MB | cut | repair | repaired | 65.8 | 26.1 | 1.6 | 0.0 | 0.1 | 0.1 | 1261 |
| aac.m4a, 802 MB | healthy | probe |  | 0.0 | 1.2 | 1.2 | 0.5 | 0.6 | 0.6 | 0 |
| aac.m4a, 802 MB | healthy | overview |  | 0.0 | 0.6 | 0.6 | 0.1 | 0.6 | 0.6 | 0 |
| aac.m4a, 802 MB | healthy | read |  | 20.4 | 3.1 | 1.4 | 0.4 | 1.1 | 1.1 | 12 |
| aac.m4a, 802 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 4.6 | 4.9 | 4.9 | 0.2 | 0.1 | 0.1 | 21 |
| aac.m4a, 802 MB | healthy | check | intact | 19.2 | 0.6 | 0.5 | 0.2 | 0.1 | 0.0 | 11 |
| aac.m4a, 802 MB | healthy | hash coded |  | 4.4 | 0.5 | 0.5 | 0.2 | 0.0 | 0.0 | 9 |
| aac.m4a, 802 MB | healthy | hash decoded |  | 40.7 | 1.4 | 0.7 | 0.1 | 0.1 | 0.1 | 16 |
| aac.m4a, 802 MB | healthy | fingerprint |  | 33.7 | 2.3 | 1.5 | 0.1 | 0.0 | 0.0 | 10 |
| aac.m4a, 802 MB | healthy | analyze |  | 117.1 | 51.2 | 35.8 | 6.1 | 0.1 | 0.1 | 51 |
| aac.m4a, 802 MB | healthy | read tags |  | 0.0 | 0.2 | 0.2 | 0.1 | 0.0 | 0.0 | 0 |
| aac.m4a, 802 MB | healthy | repair | intact | 22.7 | 5.2 | 5.2 | 0.0 | 0.0 | 0.0 | 464 |
| aac.m4a, 802 MB | healthy | cut | sound is missing here, a repair can fill the gap at byte 3322935 (120.024 s) | 0.0 | 0.6 | 0.6 | 0.0 | 0.2 | 0.2 | 21 |
| aac.m4a, 802 MB | healthy | write tags |  | 0.1 | 13.0 | 13.0 | 0.0 | 3.1 | 3.1 | 12 |
| aac.m4a, 813 MB | damaged | probe |  | 0.0 | 1.2 | 1.2 | 0.2 | 0.6 | 0.6 | 0 |
| aac.m4a, 813 MB | damaged | overview |  | 0.0 | 1.1 | 1.1 | 0.1 | 0.1 | 0.1 | 0 |
| aac.m4a, 813 MB | damaged | read |  | 21.7 | 1.3 | 0.5 | 0.2 | 0.0 | 0.0 | 9 |
| aac.m4a, 813 MB | damaged | check | damaged | 21.9 | 4.3 | 0.5 | 3.2 | 0.1 | 0.0 | 17 |
| aac.m4a, 813 MB | damaged | hash coded |  | 6.4 | 0.6 | 0.6 | 0.1 | 0.0 | 0.0 | 15 |
| aac.m4a, 813 MB | damaged | read tags |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.0 | 0.0 | 0 |
| aac.m4a, 813 MB | damaged | repair | repaired | 80.5 | 26.1 | 2.8 | 0.0 | 0.2 | 0.2 | 310 |
| aac.m4a, 732 MB | cut | probe | the description of the sound (moov) is missing at byte 732454858 | 0.0 | 0.3 | 0.3 | 0.3 | 0.2 | 0.2 | 0 |
| aac.m4a, 732 MB | cut | overview |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.3 | 0.3 | 0 |
| aac.m4a, 732 MB | cut | read | the description of the sound (moov) is missing at byte 732454858 | 0.0 | 0.2 | 0.2 | 0.1 | 0.2 | 0.2 | 0 |
| aac.m4a, 732 MB | cut | check | damaged | 0.0 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 0 |
| aac.m4a, 732 MB | cut | hash coded | the description of the sound (moov) is missing at byte 732454858 | 0.0 | 0.2 | 0.2 | 0.2 | 0.1 | 0.1 | 0 |
| aac.m4a, 732 MB | cut | read tags |  | 0.0 | 0.0 | 0.0 | 0.0 | - | - | 0 |
| aac.m4a, 732 MB | cut | repair | repaired | 50.5 | 18.8 | 18.8 | 0.0 | 3.3 | 3.3 | 16720 |
| alac.m4a, 814 MB | healthy | probe |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.2 | 0.2 | 0 |
| alac.m4a, 814 MB | healthy | overview |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.2 | 0.2 | 0 |
| alac.m4a, 814 MB | healthy | read |  | 23.0 | 8.5 | 5.3 | 571.1 | 2.7 | 2.7 | 571 |
| alac.m4a, 814 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 6.5 | 6.9 | 6.9 | 0.9 | 0.2 | 0.2 | 3 |
| alac.m4a, 814 MB | healthy | check | intact | 11.5 | 1.9 | 0.4 | 0.3 | 0.2 | 0.2 | 2 |
| alac.m4a, 814 MB | healthy | hash coded |  | 1.8 | 0.2 | 0.2 | 0.2 | 0.0 | 0.0 | 1 |
| alac.m4a, 814 MB | healthy | hash decoded |  | 15.5 | 1.6 | 0.5 | 0.1 | 0.2 | 0.2 | 1 |
| alac.m4a, 814 MB | healthy | fingerprint |  | 13.6 | 1.6 | 1.6 | 0.1 | 0.2 | 0.2 | 2 |
| alac.m4a, 814 MB | healthy | analyze |  | 24.4 | 3.8 | 2.7 | 0.1 | 0.5 | 0.5 | 4 |
| alac.m4a, 814 MB | healthy | read tags |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.0 | 0.0 | 0 |
| alac.m4a, 814 MB | healthy | repair | intact | 11.9 | 1.4 | 0.4 | 0.0 | 0.1 | 0.1 | 1 |
| alac.m4a, 814 MB | healthy | cut |  | 0.3 | 0.9 | 0.9 | 0.0 | 0.4 | 0.3 | 2 |
| alac.m4a, 814 MB | healthy | write tags |  | 0.0 | 10.5 | 10.5 | 0.0 | 0.1 | 0.1 | 10 |
| alac.m4a, 825 MB | damaged | probe |  | 0.0 | 0.4 | 0.4 | 0.4 | 0.2 | 0.2 | 0 |
| alac.m4a, 825 MB | damaged | overview |  | 0.0 | 0.6 | 0.6 | 0.3 | 0.1 | 0.1 | 0 |
| alac.m4a, 825 MB | damaged | read |  | 12.3 | 2.1 | 0.4 | 0.1 | 0.2 | 0.2 | 2 |
| alac.m4a, 825 MB | damaged | check | damaged | 11.8 | 3.3 | 0.4 | 0.2 | 0.2 | 0.2 | 4 |
| alac.m4a, 825 MB | damaged | hash coded |  | 1.8 | 0.2 | 0.2 | 0.2 | 0.0 | 0.0 | 1 |
| alac.m4a, 825 MB | damaged | read tags |  | 0.0 | 2.4 | 2.4 | 0.2 | 1.6 | 1.6 | 0 |
| alac.m4a, 825 MB | damaged | repair | repaired | 35.9 | 5.3 | 2.0 | 0.0 | 5.4 | 0.2 | 222 |
| alac.m4a, 743 MB | cut | probe | the description of the sound (moov) is missing at byte 743071958 | 0.0 | 0.3 | 0.3 | 0.3 | 0.1 | 0.1 | 0 |
| alac.m4a, 743 MB | cut | overview |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.1 | 0.1 | 0 |
| alac.m4a, 743 MB | cut | read | the description of the sound (moov) is missing at byte 743071958 | 0.0 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 0 |
| alac.m4a, 743 MB | cut | check | damaged | 0.0 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| alac.m4a, 743 MB | cut | hash coded | the description of the sound (moov) is missing at byte 743071958 | 0.0 | 0.3 | 0.2 | 0.3 | 0.0 | 0.0 | 0 |
| alac.m4a, 743 MB | cut | read tags |  | 0.0 | 0.0 | 0.0 | 0.0 | - | - | 0 |
| alac.m4a, 743 MB | cut | repair | repaired | 35.1 | 11.6 | 2.1 | 0.0 | 0.5 | 0.1 | 12142 |
| vorbis.ogg, 804 MB | healthy | probe |  | 0.1 | 5.2 | 5.2 | 89.2 | - | - | 0 |
| vorbis.ogg, 804 MB | healthy | overview |  | 0.0 | 0.3 | 0.3 | 0.1 | 0.1 | 0.1 | 0 |
| vorbis.ogg, 804 MB | healthy | read |  | 23.9 | 6.3 | 5.2 | 507.8 | 0.1 | 0.1 | 508 |
| vorbis.ogg, 804 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 5.9 | 1.6 | 1.3 | 0.1 | 0.1 | 0.1 | 2 |
| vorbis.ogg, 804 MB | healthy | check | intact | 20.7 | 1.0 | 0.5 | 0.1 | 0.1 | 0.1 | 1 |
| vorbis.ogg, 804 MB | healthy | hash coded |  | 4.5 | 1.6 | 1.3 | 1.6 | 0.0 | 0.0 | 2 |
| vorbis.ogg, 804 MB | healthy | hash decoded |  | 32.9 | 3.0 | 0.4 | 0.3 | 0.1 | 0.1 | 1 |
| vorbis.ogg, 804 MB | healthy | fingerprint |  | 29.7 | 1.4 | 1.3 | 0.1 | 0.1 | 0.1 | 3 |
| vorbis.ogg, 804 MB | healthy | analyze |  | 85.0 | 20.9 | 14.2 | 6.1 | 0.1 | 0.1 | 12 |
| vorbis.ogg, 804 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| vorbis.ogg, 804 MB | healthy | repair | intact | 21.6 | 3.0 | 0.4 | 0.0 | 0.1 | 0.1 | 3 |
| vorbis.ogg, 804 MB | healthy | cut |  | 4.0 | 6.0 | 5.1 | 0.0 | 1.1 | 0.2 | 6 |
| vorbis.ogg, 804 MB | healthy | write tags |  | 6.6 | 6.3 | 6.3 | 0.0 | 12.0 | 12.0 | 72 |
| vorbis.ogg, 815 MB | damaged | probe |  | 0.1 | 15.7 | 15.7 | 0.3 | 14.4 | 14.4 | 0 |
| vorbis.ogg, 815 MB | damaged | overview |  | 0.1 | 12.9 | 12.9 | 0.2 | 2.6 | 2.6 | 0 |
| vorbis.ogg, 815 MB | damaged | read |  | 22.1 | 13.5 | 13.5 | 0.3 | 5.0 | 5.0 | 42 |
| vorbis.ogg, 815 MB | damaged | check | damaged | 20.5 | 20.7 | 13.4 | 1.4 | 4.5 | 4.5 | 68 |
| vorbis.ogg, 815 MB | damaged | hash coded |  | 5.5 | 14.4 | 14.4 | 3.4 | 8.9 | 6.1 | 43 |
| vorbis.ogg, 815 MB | damaged | read tags |  | 0.1 | 3.9 | 2.7 | 0.3 | 0.1 | 0.1 | 0 |
| vorbis.ogg, 815 MB | damaged | repair | repaired | 80.1 | 23.1 | 14.3 | 0.0 | 3.5 | 3.5 | 61 |
| vorbis.ogg, 733 MB | cut | probe |  | 0.0 | 13.2 | 13.2 | 0.2 | 12.1 | 12.1 | 0 |
| vorbis.ogg, 733 MB | cut | overview |  | 0.0 | 10.0 | 10.0 | 0.2 | 3.1 | 3.1 | 0 |
| vorbis.ogg, 733 MB | cut | read |  | 20.9 | 9.8 | 9.8 | 0.2 | 4.4 | 4.4 | 33 |
| vorbis.ogg, 733 MB | cut | check | damaged | 20.6 | 11.7 | 11.7 | 0.1 | 4.3 | 4.3 | 49 |
| vorbis.ogg, 733 MB | cut | hash coded |  | 3.7 | 10.8 | 10.8 | 0.2 | 3.5 | 3.5 | 34 |
| vorbis.ogg, 733 MB | cut | read tags |  | 0.1 | 1.8 | 1.8 | 0.1 | 0.7 | 0.7 | 0 |
| vorbis.ogg, 733 MB | cut | repair | repaired | 56.2 | 11.3 | 11.3 | 0.0 | 6.2 | 6.2 | 50 |
| flac.mka, 810 MB | healthy | probe |  | 0.0 | 0.4 | 0.4 | 0.4 | 0.1 | 0.1 | 0 |
| flac.mka, 810 MB | healthy | overview |  | 0.0 | 0.1 | 0.1 | 0.0 | 0.0 | 0.0 | 0 |
| flac.mka, 810 MB | healthy | read |  | 3.7 | 3.4 | 3.0 | 3.4 | 0.2 | 0.2 | 4 |
| flac.mka, 810 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 1.7 | 1.4 | 1.4 | 0.9 | 0.1 | 0.1 | 1 |
| flac.mka, 810 MB | healthy | check | damaged | 7.1 | 0.6 | 0.2 | 0.2 | 0.1 | 0.1 | 37 |
| flac.mka, 810 MB | healthy | hash coded |  | 2.0 | 1.3 | 1.3 | 1.3 | 0.1 | 0.1 | 1 |
| flac.mka, 810 MB | healthy | hash decoded |  | 7.7 | 3.5 | 3.5 | 3.5 | 0.1 | 0.1 | 4 |
| flac.mka, 810 MB | healthy | fingerprint |  | 5.6 | 1.4 | 1.4 | 0.2 | 0.1 | 0.1 | 1 |
| flac.mka, 810 MB | healthy | analyze |  | 20.5 | 3.7 | 3.7 | 1.7 | 0.4 | 0.4 | 3 |
| flac.mka, 810 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| flac.mka, 810 MB | healthy | repair | repaired | 24.6 | 5.1 | 5.1 | 0.0 | 0.2 | 0.2 | 3454 |
| flac.mka, 810 MB | healthy | cut | unsupported: cutting a stream whose numbered frames have different lengths at byte 13389588 | 0.0 | 0.1 | 0.1 | 0.0 | 0.3 | 0.3 | 3 |
| flac.mka, 810 MB | healthy | write tags |  | 0.1 | 10.5 | 10.5 | 0.0 | 0.1 | 0.1 | 41 |
| flac.mka, 818 MB | damaged | probe |  | 0.0 | 0.3 | 0.3 | 0.3 | 0.1 | 0.1 | 0 |
| flac.mka, 818 MB | damaged | overview |  | 0.0 | 0.5 | 0.5 | 0.3 | 0.1 | 0.1 | 0 |
| flac.mka, 818 MB | damaged | read |  | 3.1 | 2.1 | 2.1 | 2.1 | 0.1 | 0.1 | 2 |
| flac.mka, 818 MB | damaged | check | damaged | 3.1 | 0.2 | 0.2 | 0.2 | 0.1 | 0.1 | 35 |
| flac.mka, 818 MB | damaged | hash coded |  | 2.5 | 3.7 | 1.7 | 3.7 | 0.1 | 0.1 | 4 |
| flac.mka, 818 MB | damaged | read tags |  | 0.0 | 1.6 | 1.5 | 0.1 | 0.2 | 0.2 | 0 |
| flac.mka, 818 MB | damaged | repair | repaired | 16.7 | 1.2 | 1.2 | 0.0 | 0.1 | 0.1 | 2846 |
| flac.mka, 736 MB | cut | probe |  | 0.0 | 0.4 | 0.4 | 0.4 | 0.1 | 0.1 | 0 |
| flac.mka, 736 MB | cut | overview |  | 0.0 | 1.0 | 0.1 | 1.0 | 0.0 | 0.0 | 0 |
| flac.mka, 736 MB | cut | read |  | 3.3 | 1.0 | 1.0 | 1.0 | 0.2 | 0.2 | 1 |
| flac.mka, 736 MB | cut | check | damaged | 3.1 | 1.0 | 0.6 | 0.5 | 0.2 | 0.2 | 29 |
| flac.mka, 736 MB | cut | hash coded |  | 2.2 | 3.6 | 3.6 | 3.6 | 0.1 | 0.1 | 5 |
| flac.mka, 736 MB | cut | read tags |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.0 | 0.0 | 0 |
| flac.mka, 736 MB | cut | repair | repaired | 22.6 | 9.1 | 5.1 | 0.0 | 3.1 | 0.2 | 5197 |
| aac.mkv, 801 MB | healthy | probe |  | 0.0 | 0.4 | 0.4 | 0.4 | 0.2 | 0.2 | 0 |
| aac.mkv, 801 MB | healthy | overview |  | 0.0 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| aac.mkv, 801 MB | healthy | read |  | 34.7 | 23.5 | 2.7 | 9.0 | 0.2 | 0.2 | 24 |
| aac.mkv, 801 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 7.1 | 10.4 | 0.9 | 6.0 | 3.2 | 0.1 | 11 |
| aac.mkv, 801 MB | healthy | check | intact | 34.2 | 14.6 | 5.1 | 11.2 | 0.2 | 0.2 | 783 |
| aac.mkv, 801 MB | healthy | hash coded |  | 9.4 | 5.2 | 5.2 | 9.6 | 0.1 | 0.1 | 10 |
| aac.mkv, 801 MB | healthy | hash decoded |  | 47.3 | 3.1 | 0.2 | 0.7 | 0.2 | 0.2 | 3 |
| aac.mkv, 801 MB | healthy | fingerprint |  | 41.6 | 6.1 | 1.5 | 2.9 | 0.4 | 0.2 | 6 |
| aac.mkv, 801 MB | healthy | analyze |  | 124.2 | 23.1 | 18.6 | 10.1 | 0.2 | 0.2 | 24 |
| aac.mkv, 801 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| aac.mkv, 801 MB | healthy | repair | intact | 23.2 | 3.6 | 0.2 | 0.0 | 0.2 | 0.2 | 142 |
| aac.mkv, 801 MB | healthy | cut |  | 9.1 | 5.1 | 5.1 | 0.0 | 1.1 | 1.1 | 14 |
| aac.mkv, 801 MB | healthy | write tags |  | 0.2 | 13.0 | 13.0 | 0.0 | 0.0 | 0.0 | 156 |
| aac.mkv, 809 MB | damaged | probe |  | 0.0 | 0.4 | 0.4 | 0.4 | 0.1 | 0.1 | 0 |
| aac.mkv, 809 MB | damaged | overview |  | 0.0 | 0.4 | 0.4 | 0.2 | 0.2 | 0.2 | 0 |
| aac.mkv, 809 MB | damaged | read |  | 25.1 | 0.4 | 0.4 | 0.1 | 0.2 | 0.2 | 1 |
| aac.mkv, 809 MB | damaged | check | damaged | 51.9 | 25.3 | 0.3 | 11.2 | 3.1 | 0.1 | 147 |
| aac.mkv, 809 MB | damaged | hash coded |  | 9.6 | 0.8 | 0.2 | 0.2 | 1.1 | 0.2 | 3 |
| aac.mkv, 809 MB | damaged | read tags |  | 0.1 | 26.2 | 1.6 | 0.2 | 9.9 | 1.8 | 0 |
| aac.mkv, 809 MB | damaged | repair | repaired | 278.0 | 69.1 | 5.1 | 0.0 | 0.2 | 0.2 | 925 |
| aac.mkv, 728 MB | cut | probe |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.1 | 0.1 | 0 |
| aac.mkv, 728 MB | cut | overview |  | 0.1 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| aac.mkv, 728 MB | cut | read |  | 30.2 | 20.9 | 0.6 | 4.1 | 2.0 | 0.3 | 21 |
| aac.mkv, 728 MB | cut | check | damaged | 35.4 | 20.1 | 0.4 | 12.1 | 0.3 | 0.3 | 127 |
| aac.mkv, 728 MB | cut | hash coded |  | 11.4 | 6.0 | 5.1 | 6.0 | 0.1 | 0.0 | 6 |
| aac.mkv, 728 MB | cut | read tags |  | 0.1 | 1.0 | 0.8 | 1.0 | 0.9 | 0.9 | 0 |
| aac.mkv, 728 MB | cut | repair | repaired | 184.1 | 27.3 | 3.9 | 0.0 | 0.6 | 0.5 | 176 |
| aac.ts, 802 MB | healthy | probe |  | 8.0 | 10.2 | 3.5 | 10.2 | 0.1 | 0.1 | 6 |
| aac.ts, 802 MB | healthy | overview |  | 0.0 | 0.4 | 0.1 | 0.4 | 0.0 | 0.0 | 0 |
| aac.ts, 802 MB | healthy | read |  | 43.3 | 42.0 | 4.7 | 10.1 | 0.1 | 0.1 | 8694 |
| aac.ts, 802 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 9.8 | 5.1 | 5.1 | 1.5 | 2.9 | 2.9 | 5190 |
| aac.ts, 802 MB | healthy | check | intact | 27.9 | 9.5 | 9.5 | 3.5 | 4.8 | 0.1 | 6993 |
| aac.ts, 802 MB | healthy | hash coded |  | 14.7 | 10.0 | 10.0 | 3.1 | 0.0 | 0.0 | 5991 |
| aac.ts, 802 MB | healthy | hash decoded |  | 50.5 | 10.2 | 10.2 | 2.9 | 3.0 | 0.1 | 5115 |
| aac.ts, 802 MB | healthy | fingerprint |  | 40.9 | 8.2 | 8.2 | 0.6 | 9.7 | 0.1 | 4794 |
| aac.ts, 802 MB | healthy | analyze |  | 93.2 | 17.2 | 17.2 | 3.5 | 0.1 | 0.1 | 5122 |
| aac.ts, 802 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| aac.ts, 802 MB | healthy | repair | intact | 27.9 | 7.8 | 7.8 | 0.0 | 0.1 | 0.1 | 4613 |
| aac.ts, 802 MB | healthy | cut |  | 19.1 | 10.0 | 10.0 | 0.0 | 7.7 | 7.7 | 6577 |
| aac.ts, 802 MB | healthy | write tags | unsupported: writing tags into mpegts | 0.0 | 1.9 | 1.2 | 0.0 | - | - | 0 |
| aac.ts, 802 MB | damaged | probe |  | 10.7 | 5.3 | 1.1 | 5.3 | 3.9 | 0.0 | 4 |
| aac.ts, 802 MB | damaged | overview |  | 0.0 | 4.0 | 2.1 | 4.0 | 3.0 | 1.1 | 4 |
| aac.ts, 802 MB | damaged | read |  | 61.3 | 18.1 | 7.8 | 16.1 | 0.1 | 0.1 | 11423 |
| aac.ts, 802 MB | damaged | check | damaged | 124.4 | 70.1 | 5.9 | 48.0 | 7.0 | 0.1 | 17496 |
| aac.ts, 802 MB | damaged | hash coded |  | 12.7 | 3.6 | 3.6 | 0.2 | 0.0 | 0.0 | 4445 |
| aac.ts, 802 MB | damaged | read tags |  | 0.0 | 1.1 | 1.0 | 1.1 | - | - | 0 |
| aac.ts, 802 MB | damaged | repair | repaired | 260.9 | 101.8 | 8.4 | 0.0 | 3.2 | 0.1 | 13071 |
| aac.ts, 722 MB | cut | probe |  | 15.6 | 25.0 | 5.1 | 15.0 | 2.9 | 0.0 | 6 |
| aac.ts, 722 MB | cut | overview |  | 9.1 | 8.0 | 3.5 | 5.5 | 0.1 | 0.0 | 6 |
| aac.ts, 722 MB | cut | read |  | 54.9 | 17.5 | 5.1 | 8.4 | 5.8 | 1.5 | 8923 |
| aac.ts, 722 MB | cut | check | damaged | 30.1 | 3.8 | 2.6 | 3.8 | 0.1 | 0.1 | 6585 |
| aac.ts, 722 MB | cut | hash coded |  | 11.8 | 1.7 | 1.7 | 0.1 | 0.0 | 0.0 | 4071 |
| aac.ts, 722 MB | cut | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| aac.ts, 722 MB | cut | repair | repaired | 267.1 | 78.1 | 5.1 | 0.0 | 0.1 | 0.1 | 19406 |
| mp3.flv, 804 MB | healthy | probe |  | 4.1 | 18.6 | 18.6 | 0.8 | 0.0 | 0.0 | 1 |
| mp3.flv, 804 MB | healthy | overview |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.0 | 0.0 | 0 |
| mp3.flv, 804 MB | healthy | read |  | 27.4 | 10.2 | 10.2 | 0.4 | 0.1 | 0.1 | 22 |
| mp3.flv, 804 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 7.5 | 8.8 | 8.8 | 0.1 | 17.0 | 12.1 | 22 |
| mp3.flv, 804 MB | healthy | check | intact | 22.8 | 8.7 | 8.7 | 0.2 | 4.3 | 4.3 | 23 |
| mp3.flv, 804 MB | healthy | hash coded |  | 7.0 | 9.8 | 9.8 | 3.5 | 0.0 | 0.0 | 30 |
| mp3.flv, 804 MB | healthy | hash decoded |  | 41.1 | 7.9 | 7.9 | 3.8 | 0.1 | 0.1 | 21 |
| mp3.flv, 804 MB | healthy | fingerprint |  | 46.1 | 28.3 | 8.0 | 7.8 | 0.1 | 0.1 | 22 |
| mp3.flv, 804 MB | healthy | analyze |  | 82.7 | 15.2 | 14.7 | 3.6 | 0.1 | 0.1 | 41 |
| mp3.flv, 804 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| mp3.flv, 804 MB | healthy | repair | intact | 24.7 | 10.0 | 10.0 | 0.0 | 0.0 | 0.0 | 38 |
| mp3.flv, 804 MB | healthy | cut |  | 7.2 | 8.4 | 8.4 | 0.0 | 1.8 | 1.8 | 22 |
| mp3.flv, 804 MB | healthy | write tags |  | 0.5 | 5.6 | 5.6 | 0.0 | - | - | 1 |
| mp3.flv, 804 MB | damaged | probe |  | 3.0 | 12.9 | 12.9 | 2.2 | 0.4 | 0.0 | 2 |
| mp3.flv, 804 MB | damaged | overview |  | 0.0 | 3.8 | 2.1 | 3.8 | 0.0 | 0.0 | 2 |
| mp3.flv, 804 MB | damaged | read |  | 25.1 | 18.7 | 18.7 | 3.3 | 0.1 | 0.1 | 44 |
| mp3.flv, 804 MB | damaged | check | damaged | 45.4 | 14.1 | 11.0 | 13.6 | 3.2 | 0.0 | 55 |
| mp3.flv, 804 MB | damaged | hash coded |  | 6.0 | 8.1 | 8.1 | 0.1 | 0.0 | 0.0 | 23 |
| mp3.flv, 804 MB | damaged | read tags |  | 0.0 | 2.9 | 2.9 | 2.9 | - | - | 0 |
| mp3.flv, 804 MB | damaged | repair | repaired | 243.6 | 69.6 | 18.7 | 0.0 | 1.1 | 0.0 | 5307 |
| mp3.flv, 724 MB | cut | probe |  | 13.4 | 49.9 | 16.6 | 39.2 | 3.0 | 0.0 | 40 |
| mp3.flv, 724 MB | cut | overview |  | 13.3 | 32.9 | 16.4 | 30.0 | 1.3 | 0.0 | 30 |
| mp3.flv, 724 MB | cut | read |  | 41.5 | 32.1 | 11.1 | 15.4 | 4.3 | 4.3 | 74 |
| mp3.flv, 724 MB | cut | check | damaged | 32.6 | 17.5 | 10.4 | 6.5 | 0.1 | 0.1 | 20 |
| mp3.flv, 724 MB | cut | hash coded |  | 5.7 | 8.3 | 8.3 | 0.7 | 0.0 | 0.0 | 29 |
| mp3.flv, 724 MB | cut | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| mp3.flv, 724 MB | cut | repair | repaired | 99.6 | 27.8 | 16.6 | 0.0 | 2.3 | 2.3 | 5811 |
| fragments.mp4, 806 MB | healthy | probe |  | 0.7 | 1.7 | 1.7 | 1.1 | 0.0 | 0.0 | 0 |
| fragments.mp4, 806 MB | healthy | overview |  | 0.9 | 1.8 | 1.8 | 0.2 | 0.0 | 0.0 | 0 |
| fragments.mp4, 806 MB | healthy | read |  | 22.4 | 3.0 | 2.2 | 1.0 | 0.0 | 0.0 | 761 |
| fragments.mp4, 806 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 4.5 | 4.0 | 4.0 | 4.0 | 0.0 | 0.0 | 841 |
| fragments.mp4, 806 MB | healthy | check | intact | 21.0 | 3.0 | 2.0 | 2.0 | 0.1 | 0.1 | 1092 |
| fragments.mp4, 806 MB | healthy | hash coded |  | 9.0 | 6.5 | 3.6 | 6.5 | 0.1 | 0.0 | 1160 |
| fragments.mp4, 806 MB | healthy | hash decoded |  | 84.1 | 32.1 | 4.0 | 13.1 | 0.1 | 0.1 | 1298 |
| fragments.mp4, 806 MB | healthy | fingerprint |  | 176.3 | 80.1 | 5.1 | 42.2 | 0.0 | 0.0 | 2340 |
| fragments.mp4, 806 MB | healthy | analyze |  | 215.6 | 68.4 | 21.4 | 29.2 | 0.2 | 0.1 | 4271 |
| fragments.mp4, 806 MB | healthy | read tags |  | 0.4 | 3.8 | 2.4 | 3.8 | 2.6 | 2.6 | 0 |
| fragments.mp4, 806 MB | healthy | repair | intact | 41.9 | 15.1 | 4.9 | 0.0 | 0.0 | 0.0 | 2414 |
| fragments.mp4, 806 MB | healthy | cut | sound is missing here, a repair can fill the gap at byte 3358415 (120.047 s) | 4.0 | 12.5 | 5.1 | 0.0 | 1.8 | 1.1 | 3997 |
| fragments.mp4, 806 MB | healthy | write tags |  | 2.1 | 9.0 | 8.0 | 0.0 | 1.3 | 0.0 | 771 |
| fragments.mp4, 817 MB | damaged | probe |  | 1.1 | 5.9 | 5.1 | 5.9 | 0.0 | 0.0 | 0 |
| fragments.mp4, 817 MB | damaged | overview |  | 1.4 | 3.5 | 3.5 | 3.5 | 0.1 | 0.0 | 0 |
| fragments.mp4, 817 MB | damaged | read |  | 34.9 | 8.0 | 5.1 | 12.9 | 0.0 | 0.0 | 1071 |
| fragments.mp4, 817 MB | damaged | check | damaged | 20.3 | 3.2 | 3.1 | 3.2 | 0.0 | 0.0 | 1357 |
| fragments.mp4, 817 MB | damaged | hash coded |  | 5.0 | 2.0 | 0.8 | 2.0 | 0.0 | 0.0 | 697 |
| fragments.mp4, 817 MB | damaged | read tags |  | 0.2 | 2.5 | 2.5 | 0.2 | 0.0 | 0.0 | 0 |
| fragments.mp4, 817 MB | damaged | repair | repaired | 274.5 | 235.8 | 29.1 | 0.0 | 43.9 | 14.7 | 78490 |
| fragments.mp4, 735 MB | cut | probe |  | 0.8 | 2.1 | 2.1 | 0.7 | 0.0 | 0.0 | 0 |
| fragments.mp4, 735 MB | cut | overview |  | 1.1 | 3.8 | 1.9 | 3.8 | 0.2 | 0.0 | 0 |
| fragments.mp4, 735 MB | cut | read |  | 37.1 | 35.4 | 5.1 | 6.7 | 0.1 | 0.1 | 915 |
| fragments.mp4, 735 MB | cut | check | damaged | 39.3 | 14.7 | 3.8 | 8.1 | 0.5 | 0.0 | 1181 |
| fragments.mp4, 735 MB | cut | hash coded |  | 6.2 | 3.7 | 0.9 | 0.9 | 0.0 | 0.0 | 996 |
| fragments.mp4, 735 MB | cut | read tags |  | 0.3 | 3.3 | 3.2 | 3.3 | 0.0 | 0.0 | 0 |
| fragments.mp4, 735 MB | cut | repair | repaired | 165.4 | 32.0 | 26.8 | 0.0 | 9.3 | 9.1 | 34581 |
| wavpack.wv, 812 MB | healthy | probe |  | 0.2 | 0.3 | 0.3 | 0.2 | 0.1 | 0.1 | 0 |
| wavpack.wv, 812 MB | healthy | overview |  | 0.0 | 0.1 | 0.1 | 0.1 | 0.0 | 0.0 | 0 |
| wavpack.wv, 812 MB | healthy | read |  | 10.0 | 1.7 | 1.5 | 0.3 | 1.6 | 1.6 | 2 |
| wavpack.wv, 812 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 8.3 | 4.8 | 2.1 | 0.7 | 4.4 | 1.6 | 5 |
| wavpack.wv, 812 MB | healthy | check | intact | 16.6 | 14.5 | 2.1 | 3.9 | 1.2 | 0.2 | 12 |
| wavpack.wv, 812 MB | healthy | hash coded |  | 2.5 | 5.3 | 0.6 | 5.3 | 0.2 | 0.2 | 5 |
| wavpack.wv, 812 MB | healthy | hash decoded |  | 41.3 | 43.6 | 3.6 | 13.1 | 0.9 | 0.1 | 35 |
| wavpack.wv, 812 MB | healthy | fingerprint |  | 24.9 | 26.7 | 5.5 | 9.3 | 1.9 | 1.9 | 35 |
| wavpack.wv, 812 MB | healthy | analyze |  | 89.7 | 117.5 | 4.5 | 33.4 | 13.0 | 2.7 | 115 |
| wavpack.wv, 812 MB | healthy | read tags |  | 0.0 | 4.2 | 2.1 | 4.2 | - | - | 0 |
| wavpack.wv, 812 MB | healthy | repair | intact | 23.0 | 19.2 | 4.8 | 0.0 | 1.4 | 1.4 | 18 |
| wavpack.wv, 812 MB | healthy | cut |  | 0.5 | 2.8 | 2.8 | 0.0 | 0.2 | 0.2 | 3 |
| wavpack.wv, 812 MB | healthy | write tags |  | 0.0 | 12.1 | 12.1 | 0.0 | 0.1 | 0.1 | 12 |
| wavpack.wv, 823 MB | damaged | probe |  | 0.2 | 0.4 | 0.4 | 0.3 | 0.0 | 0.0 | 0 |
| wavpack.wv, 823 MB | damaged | overview |  | 0.0 | 0.9 | 0.9 | 0.1 | 0.1 | 0.1 | 0 |
| wavpack.wv, 823 MB | damaged | read |  | 10.9 | 1.8 | 1.8 | 0.2 | 0.8 | 0.8 | 2 |
| wavpack.wv, 823 MB | damaged | check | damaged | 12.9 | 8.5 | 1.7 | 3.9 | 6.3 | 1.6 | 8 |
| wavpack.wv, 823 MB | damaged | hash coded |  | 2.9 | 9.2 | 5.1 | 8.5 | 0.1 | 0.1 | 9 |
| wavpack.wv, 823 MB | damaged | read tags |  | 0.0 | 2.4 | 2.4 | 0.2 | 1.6 | 1.5 | 0 |
| wavpack.wv, 823 MB | damaged | repair | repaired | 49.5 | 35.5 | 5.6 | 0.0 | 23.7 | 1.8 | 274 |
| wavpack.wv, 741 MB | cut | probe |  | 0.6 | 12.7 | 5.1 | 12.7 | 5.7 | 2.7 | 13 |
| wavpack.wv, 741 MB | cut | overview |  | 0.0 | 0.3 | 0.2 | 0.3 | - | - | 0 |
| wavpack.wv, 741 MB | cut | read |  | 53.4 | 66.1 | 6.8 | 42.7 | 11.4 | 2.1 | 66 |
| wavpack.wv, 741 MB | cut | check | damaged | 17.2 | 22.5 | 7.0 | 16.4 | 1.3 | 1.3 | 23 |
| wavpack.wv, 741 MB | cut | hash coded |  | 1.8 | 2.5 | 2.5 | 2.5 | 0.4 | 0.4 | 3 |
| wavpack.wv, 741 MB | cut | read tags |  | 0.0 | 0.2 | 0.2 | 0.2 | 1.6 | 0.2 | 0 |
| wavpack.wv, 741 MB | cut | repair | repaired | 47.1 | 29.8 | 5.6 | 0.0 | 1.9 | 1.8 | 230 |
| ac3.ac3, 806 MB | healthy | probe |  | 0.7 | 0.4 | 0.4 | 0.4 | 0.2 | 0.2 | 0 |
| ac3.ac3, 806 MB | healthy | overview |  | 0.0 | 0.3 | 0.3 | 0.2 | 0.3 | 0.3 | 0 |
| ac3.ac3, 806 MB | healthy | read |  | 8.8 | 0.3 | 0.2 | 0.3 | 0.2 | 0.2 | 639 |
| ac3.ac3, 806 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 9.2 | 22.3 | 5.9 | 7.2 | 0.0 | 0.0 | 504 |
| ac3.ac3, 806 MB | healthy | check | intact | 15.7 | 29.1 | 0.3 | 13.0 | 0.0 | 0.0 | 868 |
| ac3.ac3, 806 MB | healthy | hash coded |  | 7.2 | 15.8 | 5.1 | 15.8 | 0.2 | 0.0 | 1384 |
| ac3.ac3, 806 MB | healthy | hash decoded |  | 35.2 | 17.1 | 5.0 | 16.0 | 27.0 | 0.0 | 1624 |
| ac3.ac3, 806 MB | healthy | fingerprint |  | 95.1 | 52.1 | 5.1 | 49.8 | 5.8 | 0.0 | 6586 |
| ac3.ac3, 806 MB | healthy | analyze |  | 39.3 | 29.7 | 6.7 | 13.6 | 3.7 | 0.1 | 944 |
| ac3.ac3, 806 MB | healthy | read tags |  | 0.0 | 0.1 | 0.0 | 0.1 | - | - | 0 |
| ac3.ac3, 806 MB | healthy | repair | intact | 67.3 | 79.1 | 5.1 | 0.0 | 7.3 | 0.1 | 3393 |
| ac3.ac3, 806 MB | healthy | cut |  | 4.0 | 6.3 | 4.4 | 0.0 | 0.2 | 0.0 | 1223 |
| ac3.ac3, 806 MB | healthy | write tags |  | 0.9 | 5.9 | 5.5 | 0.0 | 1.1 | 1.1 | 7 |
| ac3.ac3, 814 MB | damaged | probe |  | 1.9 | 20.6 | 5.1 | 20.6 | 2.1 | 2.1 | 0 |
| ac3.ac3, 814 MB | damaged | overview |  | 0.0 | 3.9 | 2.8 | 3.7 | 3.9 | 0.0 | 0 |
| ac3.ac3, 814 MB | damaged | read |  | 16.8 | 22.3 | 5.1 | 13.6 | 0.1 | 0.0 | 1479 |
| ac3.ac3, 814 MB | damaged | check | damaged | 11.8 | 7.1 | 0.4 | 3.9 | 0.0 | 0.0 | 781 |
| ac3.ac3, 814 MB | damaged | hash coded |  | 5.5 | 3.9 | 3.6 | 3.8 | 0.1 | 0.0 | 934 |
| ac3.ac3, 814 MB | damaged | read tags |  | 0.0 | 1.5 | 1.5 | 0.1 | 1.2 | 1.2 | 0 |
| ac3.ac3, 814 MB | damaged | repair | repaired | 47.0 | 11.2 | 4.2 | 0.0 | 4.1 | 2.0 | 1103 |
| ac3.ac3, 733 MB | cut | probe |  | 0.7 | 5.3 | 2.0 | 5.3 | 0.2 | 0.1 | 0 |
| ac3.ac3, 733 MB | cut | overview |  | 0.0 | 1.8 | 1.0 | 1.8 | 0.1 | 0.1 | 0 |
| ac3.ac3, 733 MB | cut | read |  | 11.1 | 6.7 | 2.8 | 2.9 | 0.0 | 0.0 | 658 |
| ac3.ac3, 733 MB | cut | check | damaged | 9.5 | 3.1 | 3.1 | 3.1 | 1.6 | 0.0 | 553 |
| ac3.ac3, 733 MB | cut | hash coded |  | 6.5 | 13.1 | 4.5 | 9.7 | 0.5 | 0.4 | 838 |
| ac3.ac3, 733 MB | cut | read tags |  | 0.0 | 9.2 | 5.1 | 6.9 | 3.1 | 0.1 | 0 |
| ac3.ac3, 733 MB | cut | repair | repaired | 45.9 | 42.9 | 3.6 | 0.0 | 6.0 | 0.1 | 1146 |
| opus.opus, 803 MB | healthy | probe |  | 0.0 | 0.3 | 0.3 | 0.3 | 0.1 | 0.1 | 0 |
| opus.opus, 803 MB | healthy | overview |  | 0.0 | 0.1 | 0.1 | 0.0 | 0.0 | 0.0 | 0 |
| opus.opus, 803 MB | healthy | read |  | 103.7 | 16.2 | 0.4 | 9.6 | 6.7 | 0.2 | 16 |
| opus.opus, 803 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 30.0 | 31.0 | 1.7 | 11.1 | 1.1 | 0.2 | 17 |
| opus.opus, 803 MB | healthy | check | intact | 90.8 | 17.2 | 0.3 | 3.9 | 5.1 | 0.1 | 12 |
| opus.opus, 803 MB | healthy | hash coded |  | 12.1 | 21.1 | 5.1 | 7.8 | 2.6 | 0.0 | 21 |
| opus.opus, 803 MB | healthy | hash decoded |  | 240.4 | 104.2 | 0.9 | 46.1 | 0.3 | 0.2 | 104 |
| opus.opus, 803 MB | healthy | fingerprint |  | 137.5 | 15.2 | 2.4 | 5.0 | 0.1 | 0.1 | 15 |
| opus.opus, 803 MB | healthy | analyze |  | 161.6 | 34.9 | 12.9 | 9.1 | 3.2 | 0.1 | 29 |
| opus.opus, 803 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| opus.opus, 803 MB | healthy | repair | intact | 87.4 | 11.5 | 0.4 | 0.0 | 0.1 | 0.1 | 11 |
| opus.opus, 803 MB | healthy | cut |  | 4.9 | 4.0 | 1.8 | 0.0 | 0.1 | 0.1 | 5 |
| opus.opus, 803 MB | healthy | write tags |  | 2.4 | 5.7 | 5.6 | 0.0 | 11.1 | 6.4 | 64 |
| opus.opus, 814 MB | damaged | probe |  | 0.1 | 2.0 | 1.1 | 2.0 | 1.6 | 0.6 | 0 |
| opus.opus, 814 MB | damaged | overview |  | 0.0 | 3.9 | 0.2 | 3.9 | 3.2 | 0.1 | 0 |
| opus.opus, 814 MB | damaged | read |  | 77.4 | 6.2 | 0.3 | 3.9 | 0.2 | 0.1 | 19 |
| opus.opus, 814 MB | damaged | check | damaged | 107.4 | 22.0 | 0.3 | 6.5 | 3.1 | 0.1 | 20 |
| opus.opus, 814 MB | damaged | hash coded |  | 7.8 | 8.1 | 2.1 | 7.7 | 2.5 | 0.0 | 27 |
| opus.opus, 814 MB | damaged | read tags |  | 0.1 | 3.0 | 2.9 | 2.8 | 0.2 | 0.1 | 0 |
| opus.opus, 814 MB | damaged | repair | repaired | 477.6 | 90.2 | 9.8 | 0.0 | 57.0 | 6.8 | 90 |
| opus.opus, 733 MB | cut | probe |  | 0.1 | 16.7 | 4.1 | 16.7 | 2.0 | 0.0 | 0 |
| opus.opus, 733 MB | cut | overview |  | 0.2 | 9.5 | 3.5 | 9.5 | 1.6 | 0.1 | 0 |
| opus.opus, 733 MB | cut | read |  | 171.8 | 58.3 | 3.5 | 24.2 | 5.1 | 0.0 | 58 |
| opus.opus, 733 MB | cut | check | damaged | 193.8 | 89.2 | 3.6 | 30.0 | 0.2 | 0.2 | 93 |
| opus.opus, 733 MB | cut | hash coded |  | 8.2 | 15.5 | 5.1 | 15.5 | 6.5 | 0.0 | 68 |
| opus.opus, 733 MB | cut | read tags |  | 0.3 | 19.1 | 2.8 | 5.5 | 5.6 | 0.1 | 0 |
| opus.opus, 733 MB | cut | repair | repaired | 366.0 | 109.2 | 11.5 | 0.0 | 8.0 | 3.7 | 248 |
| speex.ogg, 100 MB | healthy | probe |  | 0.0 | 2.2 | 1.2 | 2.2 | 0.0 | 0.0 | 0 |
| speex.ogg, 100 MB | healthy | overview |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.7 | 0.3 | 0 |
| speex.ogg, 100 MB | healthy | read |  | 36.6 | 46.4 | 0.6 | 4.5 | 5.0 | 0.2 | 20 |
| speex.ogg, 100 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 11.8 | 26.1 | 3.6 | 10.9 | 2.4 | 0.1 | 26 |
| speex.ogg, 100 MB | healthy | check | intact | 31.0 | 9.7 | 0.2 | 3.6 | 0.1 | 0.0 | 10 |
| speex.ogg, 100 MB | healthy | hash coded |  | 3.6 | 0.6 | 0.1 | 0.2 | 0.0 | 0.0 | 1 |
| speex.ogg, 100 MB | healthy | hash decoded |  | 31.4 | 1.4 | 0.1 | 0.1 | 0.0 | 0.0 | 2 |
| speex.ogg, 100 MB | healthy | fingerprint |  | 41.1 | 28.1 | 1.5 | 6.1 | 0.1 | 0.1 | 28 |
| speex.ogg, 100 MB | healthy | analyze |  | 212.7 | 76.2 | 15.5 | 28.0 | 7.7 | 0.1 | 76 |
| speex.ogg, 100 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| speex.ogg, 100 MB | healthy | repair | intact | 20.9 | 4.0 | 0.2 | 0.0 | 0.1 | 0.1 | 4 |
| speex.ogg, 100 MB | healthy | cut |  | 3.2 | 4.0 | 1.1 | 0.0 | 2.5 | 0.0 | 19 |
| speex.ogg, 100 MB | healthy | write tags |  | 1.5 | 6.5 | 5.2 | 0.0 | 9.4 | 9.1 | 67 |
| speex.ogg, 111 MB | damaged | probe | a page with headers is broken at byte 8555325 | 0.0 | 0.9 | 0.9 | 0.4 | 0.1 | 0.1 | 0 |
| speex.ogg, 111 MB | damaged | overview |  | 0.0 | 0.4 | 0.4 | 0.4 | 0.1 | 0.1 | 0 |
| speex.ogg, 111 MB | damaged | read | a page with headers is broken at byte 8555325 | 0.0 | 0.2 | 0.2 | 0.2 | 0.0 | 0.0 | 0 |
| speex.ogg, 111 MB | damaged | check | damaged | 0.0 | 0.2 | 0.2 | 0.2 | 0.1 | 0.1 | 0 |
| speex.ogg, 111 MB | damaged | hash coded | a page with headers is broken at byte 8555325 | 0.0 | 0.6 | 0.6 | 0.6 | 0.1 | 0.1 | 0 |
| speex.ogg, 111 MB | damaged | read tags |  | 0.0 | 0.3 | 0.2 | 0.2 | 0.0 | 0.0 | 0 |
| speex.ogg, 111 MB | damaged | repair | unrecoverable | 0.3 | 0.2 | 0.2 | 0.0 | 0.0 | 0.0 | 18 |
| speex.ogg, 100 MB | cut | probe | a page with headers is broken at byte 8555325 | 0.0 | 0.9 | 0.9 | 0.3 | 0.0 | 0.0 | 0 |
| speex.ogg, 100 MB | cut | overview |  | 0.0 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 0 |
| speex.ogg, 100 MB | cut | read | a page with headers is broken at byte 8555325 | 0.0 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 0 |
| speex.ogg, 100 MB | cut | check | damaged | 0.0 | 1.4 | 1.4 | 1.4 | 0.1 | 0.1 | 0 |
| speex.ogg, 100 MB | cut | hash coded | a page with headers is broken at byte 8555325 | 0.0 | 0.2 | 0.2 | 0.2 | 0.1 | 0.1 | 0 |
| speex.ogg, 100 MB | cut | read tags |  | 0.0 | 3.7 | 0.2 | 3.7 | 2.2 | 0.0 | 0 |
| speex.ogg, 100 MB | cut | repair | unrecoverable | 0.6 | 4.0 | 3.8 | 0.0 | 0.1 | 0.1 | 32 |
| sbc.sbc, 807 MB | healthy | probe |  | 20.9 | 0.9 | 0.7 | 0.9 | 0.0 | 0.0 | 0 |
| sbc.sbc, 807 MB | healthy | overview |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.0 | 0.0 | 0 |
| sbc.sbc, 807 MB | healthy | read |  | 228.2 | 85.0 | 0.1 | 74.0 | 3.0 | 0.0 | 15070 |
| sbc.sbc, 807 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 70.2 | 36.2 | 9.5 | 12.0 | 0.0 | 0.0 | 35192 |
| sbc.sbc, 807 MB | healthy | check | intact | 179.0 | 33.5 | 1.1 | 6.5 | 0.1 | 0.0 | 29963 |
| sbc.sbc, 807 MB | healthy | hash coded |  | 125.7 | 33.0 | 0.3 | 9.4 | 0.0 | 0.0 | 30190 |
| sbc.sbc, 807 MB | healthy | hash decoded |  | 153.7 | 21.5 | 0.1 | 4.1 | 0.0 | 0.0 | 18688 |
| sbc.sbc, 807 MB | healthy | fingerprint |  | 178.7 | 32.0 | 1.5 | 14.3 | 0.1 | 0.0 | 14719 |
| sbc.sbc, 807 MB | healthy | analyze |  | 423.6 | 102.0 | 13.3 | 39.1 | 27.1 | 0.0 | 24191 |
| sbc.sbc, 807 MB | healthy | read tags |  | 0.0 | 0.8 | 0.8 | 0.8 | - | - | 0 |
| sbc.sbc, 807 MB | healthy | repair | intact | 273.3 | 95.9 | 2.7 | 0.0 | 9.0 | 0.0 | 105201 |
| sbc.sbc, 807 MB | healthy | cut |  | 83.5 | 18.0 | 5.2 | 0.0 | 0.3 | 0.0 | 27158 |
| sbc.sbc, 807 MB | healthy | write tags | unsupported: writing tags into sbc | 0.0 | 1.1 | 0.5 | 0.0 | 6.1 | 0.0 | 0 |
| sbc.sbc, 807 MB | damaged | probe |  | 77.8 | 85.0 | 3.2 | 66.0 | 5.3 | 0.0 | 0 |
| sbc.sbc, 807 MB | damaged | overview |  | 0.0 | 3.8 | 0.0 | 3.8 | 1.6 | 0.0 | 0 |
| sbc.sbc, 807 MB | damaged | read |  | 147.6 | 62.0 | 0.5 | 11.1 | 0.1 | 0.0 | 30452 |
| sbc.sbc, 807 MB | damaged | check | damaged | 146.6 | 13.3 | 0.4 | 7.8 | 0.1 | 0.0 | 28105 |
| sbc.sbc, 807 MB | damaged | hash coded |  | 60.0 | 7.0 | 0.3 | 3.9 | 0.0 | 0.0 | 13727 |
| sbc.sbc, 807 MB | damaged | read tags |  | 0.0 | 1.2 | 1.0 | 1.2 | 1.8 | 1.0 | 0 |
| sbc.sbc, 807 MB | damaged | repair | repaired | 465.2 | 105.0 | 5.2 | 0.0 | 0.3 | 0.3 | 41799 |
| sbc.sbc, 726 MB | cut | probe |  | 28.6 | 14.0 | 1.5 | 10.0 | 0.0 | 0.0 | 0 |
| sbc.sbc, 726 MB | cut | overview |  | 0.0 | 0.3 | 0.3 | 0.3 | 0.0 | 0.0 | 0 |
| sbc.sbc, 726 MB | cut | read |  | 108.1 | 41.0 | 0.3 | 6.3 | 0.1 | 0.0 | 30063 |
| sbc.sbc, 726 MB | cut | check | damaged | 238.7 | 36.9 | 0.5 | 14.9 | 2.7 | 0.0 | 33014 |
| sbc.sbc, 726 MB | cut | hash coded |  | 109.6 | 18.4 | 5.1 | 18.3 | 0.1 | 0.0 | 34602 |
| sbc.sbc, 726 MB | cut | read tags |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.0 | 0.0 | 0 |
| sbc.sbc, 726 MB | cut | repair | repaired | 826.1 | 72.0 | 1.0 | 0.0 | 7.0 | 0.1 | 67490 |
| nellymoser.flv, 100 MB | healthy | probe |  | 5.9 | 18.9 | 18.9 | 6.5 | - | - | 11 |
| nellymoser.flv, 100 MB | healthy | overview |  | 0.0 | 3.5 | 3.4 | 3.5 | 0.5 | 0.0 | 0 |
| nellymoser.flv, 100 MB | healthy | read |  | 21.1 | 21.8 | 21.8 | 7.1 | 6.8 | 3.7 | 49 |
| nellymoser.flv, 100 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 24.5 | 26.6 | 26.6 | 6.1 | 28.0 | 3.2 | 59 |
| nellymoser.flv, 100 MB | healthy | check | intact | 73.2 | 253.7 | 30.1 | 42.0 | 39.7 | 2.7 | 523 |
| nellymoser.flv, 100 MB | healthy | hash coded |  | 15.2 | 28.6 | 28.6 | 7.0 | 2.6 | 2.6 | 63 |
| nellymoser.flv, 100 MB | healthy | hash decoded |  | 19.6 | 29.2 | 29.1 | 3.0 | 2.9 | 2.9 | 63 |
| nellymoser.flv, 100 MB | healthy | fingerprint |  | 59.9 | 42.1 | 30.0 | 22.0 | 7.3 | 4.3 | 69 |
| nellymoser.flv, 100 MB | healthy | analyze |  | 40.2 | 32.1 | 28.0 | 8.1 | 2.5 | 2.5 | 59 |
| nellymoser.flv, 100 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| nellymoser.flv, 100 MB | healthy | repair | intact | 11.1 | 24.0 | 24.0 | 0.0 | 7.2 | 3.6 | 42 |
| nellymoser.flv, 100 MB | healthy | cut |  | 19.7 | 34.8 | 29.2 | 0.0 | - | - | 69 |
| nellymoser.flv, 100 MB | healthy | write tags |  | 0.1 | 5.7 | 5.7 | 0.0 | - | - | 1 |
| nellymoser.flv, 100 MB | damaged | probe |  | 8.8 | 29.0 | 29.0 | 3.8 | 3.1 | 3.1 | 5 |
| nellymoser.flv, 100 MB | damaged | overview |  | 0.0 | 4.3 | 1.6 | 4.3 | 0.6 | 0.6 | 4 |
| nellymoser.flv, 100 MB | damaged | read |  | 30.9 | 45.0 | 29.9 | 5.0 | 3.8 | 3.8 | 98 |
| nellymoser.flv, 100 MB | damaged | check | damaged | 26.6 | 30.5 | 29.1 | 5.0 | 2.4 | 2.4 | 66 |
| nellymoser.flv, 100 MB | damaged | hash coded |  | 11.7 | 34.0 | 28.3 | 3.5 | 3.3 | 3.2 | 69 |
| nellymoser.flv, 100 MB | damaged | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 0 |
| nellymoser.flv, 100 MB | damaged | repair | repaired | 66.4 | 32.3 | 28.6 | 0.0 | 12.0 | 7.3 | 9643 |
| nellymoser.flv, 90 MB | cut | probe |  | 9.9 | 55.4 | 24.9 | 13.8 | 7.9 | 1.4 | 28 |
| nellymoser.flv, 90 MB | cut | overview |  | 8.4 | 30.1 | 26.8 | 28.6 | 2.4 | 2.3 | 29 |
| nellymoser.flv, 90 MB | cut | read |  | 23.9 | 26.9 | 26.3 | 9.0 | 3.9 | 3.8 | 58 |
| nellymoser.flv, 90 MB | cut | check | damaged | 34.0 | 69.2 | 25.4 | 9.0 | 10.6 | 3.6 | 149 |
| nellymoser.flv, 90 MB | cut | hash coded |  | 10.3 | 26.6 | 26.6 | 6.0 | 3.7 | 3.6 | 45 |
| nellymoser.flv, 90 MB | cut | read tags |  | 0.0 | 0.2 | 0.1 | 0.2 | 0.7 | 0.0 | 0 |
| nellymoser.flv, 90 MB | cut | repair | repaired | 69.5 | 28.5 | 27.7 | 0.0 | 3.1 | 3.1 | 6614 |
| musepack.mpc, 800 MB | healthy | probe |  | 0.0 | 0.3 | 0.3 | 0.3 | 0.0 | 0.0 | 0 |
| musepack.mpc, 800 MB | healthy | overview |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| musepack.mpc, 800 MB | healthy | read |  | 31.5 | 9.1 | 2.0 | 3.9 | 0.2 | 0.2 | 475 |
| musepack.mpc, 800 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 8.9 | 16.4 | 1.4 | 5.6 | 3.1 | 0.2 | 17 |
| musepack.mpc, 800 MB | healthy | check | intact | 38.3 | 12.1 | 0.2 | 11.2 | 0.1 | 0.0 | 12 |
| musepack.mpc, 800 MB | healthy | hash coded |  | 3.0 | 6.1 | 1.1 | 6.1 | 0.0 | 0.0 | 6 |
| musepack.mpc, 800 MB | healthy | hash decoded |  | 43.3 | 4.1 | 0.3 | 3.4 | 0.1 | 0.1 | 4 |
| musepack.mpc, 800 MB | healthy | fingerprint |  | 47.9 | 24.2 | 1.8 | 11.0 | 3.1 | 0.1 | 24 |
| musepack.mpc, 800 MB | healthy | analyze |  | 129.8 | 43.7 | 15.7 | 11.5 | 0.2 | 0.2 | 26 |
| musepack.mpc, 800 MB | healthy | read tags |  | 0.0 | 2.2 | 2.2 | 2.2 | - | - | 0 |
| musepack.mpc, 800 MB | healthy | repair | intact | 23.6 | 5.1 | 5.1 | 0.0 | 0.1 | 0.1 | 13 |
| musepack.mpc, 800 MB | healthy | cut |  | 1.6 | 2.2 | 2.2 | 0.0 | 0.2 | 0.2 | 518 |
| musepack.mpc, 800 MB | healthy | write tags |  | 0.0 | 12.9 | 12.9 | 0.0 | 0.2 | 0.2 | 12 |
| musepack.mpc, 811 MB | damaged | probe |  | 0.0 | 0.3 | 0.3 | 0.3 | 0.1 | 0.1 | 0 |
| musepack.mpc, 811 MB | damaged | overview |  | 0.0 | 1.0 | 1.0 | 0.4 | 0.1 | 0.1 | 0 |
| musepack.mpc, 811 MB | damaged | read |  | 29.5 | 5.0 | 1.4 | 3.4 | 0.1 | 0.1 | 376 |
| musepack.mpc, 811 MB | damaged | check | damaged | 22.9 | 4.0 | 0.3 | 2.3 | 0.0 | 0.0 | 4 |
| musepack.mpc, 811 MB | damaged | hash coded |  | 2.4 | 2.4 | 0.1 | 2.4 | 2.6 | 0.0 | 2 |
| musepack.mpc, 811 MB | damaged | read tags |  | 0.0 | 2.3 | 2.3 | 0.2 | 1.6 | 1.5 | 0 |
| musepack.mpc, 811 MB | damaged | repair | repaired | 78.4 | 6.1 | 2.7 | 0.0 | 2.3 | 2.3 | 567 |
| musepack.mpc, 730 MB | cut | probe |  | 0.0 | 0.4 | 0.4 | 0.4 | 0.1 | 0.1 | 0 |
| musepack.mpc, 730 MB | cut | overview |  | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0 |
| musepack.mpc, 730 MB | cut | read |  | 16.1 | 1.0 | 0.2 | 1.0 | 0.2 | 0.2 | 313 |
| musepack.mpc, 730 MB | cut | check | damaged | 31.6 | 8.1 | 0.2 | 4.9 | 2.0 | 0.2 | 12 |
| musepack.mpc, 730 MB | cut | hash coded |  | 4.4 | 7.6 | 4.6 | 6.8 | 0.2 | 0.2 | 22 |
| musepack.mpc, 730 MB | cut | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 0 |
| musepack.mpc, 730 MB | cut | repair | repaired | 82.5 | 30.1 | 3.1 | 0.0 | 0.2 | 0.1 | 459 |
| truehd.thd, 811 MB | healthy | probe |  | 4.8 | 12.2 | 4.4 | 12.2 | 2.0 | 0.3 | 0 |
| truehd.thd, 811 MB | healthy | overview |  | 0.1 | 3.7 | 0.9 | 3.7 | 0.9 | 0.9 | 0 |
| truehd.thd, 811 MB | healthy | read |  | 74.7 | 22.8 | 2.4 | 14.1 | 3.1 | 0.2 | 4504 |
| truehd.thd, 811 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 14.3 | 5.4 | 5.1 | 5.4 | 0.1 | 0.1 | 3715 |
| truehd.thd, 811 MB | healthy | check | intact | 56.6 | 16.9 | 0.8 | 6.3 | 0.2 | 0.1 | 3621 |
| truehd.thd, 811 MB | healthy | hash coded |  | 8.2 | 0.5 | 0.1 | 0.1 | 0.0 | 0.0 | 2747 |
| truehd.thd, 811 MB | healthy | hash decoded |  | 64.3 | 7.2 | 0.3 | 3.2 | 0.2 | 0.2 | 2695 |
| truehd.thd, 811 MB | healthy | fingerprint |  | 64.4 | 6.4 | 2.4 | 6.4 | 0.1 | 0.1 | 4410 |
| truehd.thd, 811 MB | healthy | analyze |  | 58.3 | 14.2 | 2.9 | 4.8 | 0.3 | 0.2 | 3372 |
| truehd.thd, 811 MB | healthy | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| truehd.thd, 811 MB | healthy | repair | intact | 52.2 | 21.2 | 4.8 | 0.0 | 3.6 | 0.1 | 7328 |
| truehd.thd, 811 MB | healthy | cut |  | 9.0 | 4.2 | 1.5 | 0.0 | 0.1 | 0.1 | 3520 |
| truehd.thd, 811 MB | healthy | write tags | unsupported: writing tags into truehd | 0.0 | 0.9 | 0.5 | 0.0 | 0.4 | 0.4 | 0 |
| truehd.thd, 811 MB | damaged | probe |  | 3.6 | 4.0 | 1.8 | 4.0 | 0.3 | 0.3 | 0 |
| truehd.thd, 811 MB | damaged | overview |  | 0.0 | 0.4 | 0.4 | 0.3 | 0.5 | 0.5 | 0 |
| truehd.thd, 811 MB | damaged | read |  | 58.4 | 10.2 | 0.4 | 10.0 | 0.3 | 0.3 | 2376 |
| truehd.thd, 811 MB | damaged | check | damaged | 63.0 | 27.2 | 2.1 | 11.0 | 4.3 | 0.3 | 3099 |
| truehd.thd, 811 MB | damaged | hash coded |  | 11.4 | 4.4 | 3.0 | 4.4 | 0.1 | 0.0 | 4078 |
| truehd.thd, 811 MB | damaged | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| truehd.thd, 811 MB | damaged | repair | repaired | 435.9 | 87.2 | 5.1 | 0.0 | 4.1 | 0.4 | 11808 |
| truehd.thd, 730 MB | cut | probe |  | 2.9 | 5.0 | 3.0 | 5.0 | 0.2 | 0.2 | 0 |
| truehd.thd, 730 MB | cut | overview |  | 0.0 | 0.3 | 0.3 | 0.2 | 0.2 | 0.2 | 0 |
| truehd.thd, 730 MB | cut | read |  | 61.0 | 25.1 | 0.3 | 23.1 | 6.2 | 0.1 | 2095 |
| truehd.thd, 730 MB | cut | check | damaged | 154.5 | 42.3 | 5.1 | 31.3 | 9.0 | 0.0 | 9002 |
| truehd.thd, 730 MB | cut | hash coded |  | 10.1 | 10.3 | 2.4 | 10.3 | 0.1 | 0.0 | 3619 |
| truehd.thd, 730 MB | cut | read tags |  | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| truehd.thd, 730 MB | cut | repair | repaired | 285.1 | 92.2 | 6.9 | 0.0 | 3.7 | 0.6 | 4158 |
| truehd.mka, 811 MB | healthy | probe |  | 0.0 | 0.7 | 0.7 | 0.7 | 0.0 | 0.0 | 0 |
| truehd.mka, 811 MB | healthy | overview |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.1 | 0.1 | 0 |
| truehd.mka, 811 MB | healthy | read |  | 101.6 | 18.4 | 4.4 | 5.0 | 0.2 | 0.2 | 28 |
| truehd.mka, 811 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 23.2 | 17.1 | 3.5 | 7.0 | 0.1 | 0.1 | 24 |
| truehd.mka, 811 MB | healthy | check | intact | 87.4 | 13.0 | 3.4 | 6.0 | 3.0 | 0.0 | 19 |
| truehd.mka, 811 MB | healthy | hash coded |  | 47.6 | 5.4 | 5.1 | 5.8 | 0.0 | 0.0 | 8 |
| truehd.mka, 811 MB | healthy | hash decoded |  | 152.5 | 27.1 | 5.1 | 14.1 | 4.1 | 0.1 | 36 |
| truehd.mka, 811 MB | healthy | fingerprint |  | 331.8 | 90.0 | 5.1 | 49.0 | 8.1 | 0.1 | 96 |
| truehd.mka, 811 MB | healthy | analyze |  | 271.5 | 39.0 | 5.1 | 27.1 | 2.2 | 0.0 | 53 |
| truehd.mka, 811 MB | healthy | read tags |  | 0.0 | 1.0 | 0.5 | 1.0 | 0.1 | 0.0 | 0 |
| truehd.mka, 811 MB | healthy | repair | intact | 92.8 | 18.1 | 5.2 | 0.0 | 29.1 | 0.1 | 408 |
| truehd.mka, 811 MB | healthy | cut |  | 160.0 | 76.0 | 5.1 | 0.0 | - | - | 1663 |
| truehd.mka, 811 MB | healthy | write tags |  | 0.5 | 14.4 | 14.4 | 0.0 | 0.1 | 0.1 | 65 |
| truehd.mka, 823 MB | damaged | probe |  | 0.0 | 0.3 | 0.3 | 0.3 | 0.1 | 0.1 | 0 |
| truehd.mka, 823 MB | damaged | overview |  | 0.0 | 0.9 | 0.9 | 0.1 | 0.3 | 0.3 | 0 |
| truehd.mka, 823 MB | damaged | read |  | 87.5 | 7.1 | 1.4 | 3.8 | 0.1 | 0.1 | 29 |
| truehd.mka, 823 MB | damaged | check | damaged | 89.3 | 6.0 | 3.8 | 4.0 | 0.1 | 0.1 | 107 |
| truehd.mka, 823 MB | damaged | hash coded |  | 28.5 | 0.2 | 0.1 | 0.1 | 0.0 | 0.0 | 1 |
| truehd.mka, 823 MB | damaged | read tags |  | 0.0 | 2.6 | 2.6 | 0.4 | 1.5 | 1.5 | 0 |
| truehd.mka, 823 MB | damaged | repair | repaired | 396.4 | 69.1 | 4.1 | 0.0 | 0.1 | 0.1 | 151 |
| truehd.mka, 741 MB | cut | probe |  | 0.0 | 0.3 | 0.3 | 0.3 | 0.1 | 0.1 | 0 |
| truehd.mka, 741 MB | cut | overview |  | 0.0 | 0.1 | 0.1 | 0.1 | 0.1 | 0.1 | 0 |
| truehd.mka, 741 MB | cut | read |  | 77.1 | 11.1 | 4.0 | 9.1 | 0.4 | 0.3 | 27 |
| truehd.mka, 741 MB | cut | check | damaged | 54.7 | 5.0 | 0.9 | 3.6 | 2.0 | 0.1 | 18 |
| truehd.mka, 741 MB | cut | hash coded |  | 37.1 | 7.0 | 3.7 | 6.3 | 0.2 | 0.2 | 8 |
| truehd.mka, 741 MB | cut | read tags |  | 0.0 | 0.2 | 0.2 | 0.2 | 0.0 | 0.0 | 0 |
| truehd.mka, 741 MB | cut | repair | repaired | 320.6 | 25.4 | 3.6 | 0.0 | 2.1 | 0.3 | 192 |
| mlp.mlp, 810 MB | healthy | probe |  | 2.8 | 3.8 | 0.8 | 3.8 | 0.4 | 0.4 | 0 |
| mlp.mlp, 810 MB | healthy | overview |  | 0.0 | 0.4 | 0.4 | 0.2 | 0.2 | 0.2 | 0 |
| mlp.mlp, 810 MB | healthy | read |  | 40.5 | 2.8 | 2.8 | 2.8 | 0.1 | 0.1 | 3215 |
| mlp.mlp, 810 MB | healthy | decode | the number of decoded samples exceeds the limit of 268435456 | 10.5 | 6.3 | 1.5 | 6.2 | 0.1 | 0.1 | 3110 |
| mlp.mlp, 810 MB | healthy | check | intact | 38.9 | 7.3 | 0.9 | 7.3 | 0.1 | 0.1 | 2207 |
| mlp.mlp, 810 MB | healthy | hash coded |  | 10.1 | 3.4 | 2.4 | 3.4 | 1.2 | 0.1 | 3353 |
| mlp.mlp, 810 MB | healthy | hash decoded |  | 73.2 | 34.6 | 1.3 | 16.0 | 0.1 | 0.1 | 4694 |
| mlp.mlp, 810 MB | healthy | fingerprint |  | 72.8 | 18.1 | 2.4 | 6.0 | 0.1 | 0.1 | 5300 |
| mlp.mlp, 810 MB | healthy | analyze |  | 87.2 | 16.2 | 4.9 | 9.0 | 3.2 | 0.1 | 3284 |
| mlp.mlp, 810 MB | healthy | read tags |  | 0.0 | 0.1 | 0.0 | 0.1 | - | - | 0 |
| mlp.mlp, 810 MB | healthy | repair | intact | 161.9 | 94.2 | 3.1 | 0.0 | 3.6 | 0.0 | 8888 |
| mlp.mlp, 810 MB | healthy | cut |  | 23.3 | 23.5 | 3.5 | 0.0 | 1.2 | 0.2 | 8840 |
| mlp.mlp, 810 MB | healthy | write tags | unsupported: writing tags into truehd | 0.0 | 3.8 | 3.0 | 0.0 | 1.6 | 0.6 | 0 |
| mlp.mlp, 810 MB | damaged | probe |  | 6.1 | 8.7 | 2.7 | 8.7 | 4.5 | 0.0 | 0 |
| mlp.mlp, 810 MB | damaged | overview |  | 0.1 | 6.3 | 3.3 | 6.3 | 2.0 | 1.2 | 0 |
| mlp.mlp, 810 MB | damaged | read |  | 156.3 | 39.2 | 5.1 | 30.0 | 27.1 | 0.0 | 10606 |
| mlp.mlp, 810 MB | damaged | check | damaged | 104.2 | 28.0 | 5.1 | 28.0 | 13.2 | 0.1 | 17482 |
| mlp.mlp, 810 MB | damaged | hash coded |  | 27.8 | 25.0 | 3.5 | 24.0 | 2.7 | 0.0 | 9170 |
| mlp.mlp, 810 MB | damaged | read tags |  | 0.0 | 0.1 | 0.0 | 0.1 | - | - | 0 |
| mlp.mlp, 810 MB | damaged | repair | repaired | 300.1 | 73.8 | 10.0 | 0.0 | 10.0 | 0.8 | 7516 |
| mlp.mlp, 729 MB | cut | probe |  | 2.7 | 1.9 | 1.9 | 1.9 | 0.3 | 0.3 | 0 |
| mlp.mlp, 729 MB | cut | overview |  | 0.0 | 0.3 | 0.3 | 0.2 | 0.5 | 0.5 | 0 |
| mlp.mlp, 729 MB | cut | read |  | 38.3 | 1.5 | 1.4 | 1.5 | 0.4 | 0.3 | 2230 |
| mlp.mlp, 729 MB | cut | check | damaged | 56.4 | 32.8 | 3.7 | 11.0 | 0.3 | 0.3 | 3986 |
| mlp.mlp, 729 MB | cut | hash coded |  | 6.9 | 4.2 | 3.1 | 4.2 | 0.2 | 0.2 | 2588 |
| mlp.mlp, 729 MB | cut | read tags |  | 0.0 | 0.2 | 0.2 | 0.2 | - | - | 0 |
| mlp.mlp, 729 MB | cut | repair | repaired | 124.0 | 14.7 | 1.9 | 0.0 | 0.6 | 0.4 | 3053 |
| wma.wma, 806 MB | healthy | probe |  | 0.0 | 2.2 | 2.1 | 2.2 | 0.3 | 0.1 | 0 |
| wma.wma, 806 MB | healthy | overview |  | 0.0 | 0.8 | 0.3 | 0.8 | 1.2 | 0.0 | 0 |
| wma.wma, 806 MB | healthy | read | unsupported: the codec wmav2 | 0.0 | 0.5 | 0.4 | 0.5 | 1.3 | 0.4 | 0 |
| wma.wma, 806 MB | healthy | decode | unsupported: the codec wmav2 | 0.0 | 0.9 | 0.8 | 0.9 | - | - | 0 |
| wma.wma, 806 MB | healthy | check | unsupported | 1.3 | 3.9 | 2.5 | 3.9 | 0.2 | 0.1 | 4 |
| wma.wma, 806 MB | healthy | hash coded |  | 3.3 | 4.5 | 2.2 | 4.5 | 0.1 | 0.1 | 5 |
| wma.wma, 806 MB | healthy | hash decoded | unsupported: the codec wmav2 | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| wma.wma, 806 MB | healthy | fingerprint | unsupported: the codec wmav2 | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| wma.wma, 806 MB | healthy | analyze | unsupported: the codec wmav2 | 0.0 | 0.1 | 0.1 | 0.1 | - | - | 0 |
| wma.wma, 806 MB | healthy | read tags |  | 0.0 | 0.1 | 0.0 | 0.1 | - | - | 0 |
| wma.wma, 806 MB | healthy | repair | unsupported | 2.1 | 4.2 | 3.3 | 0.0 | 0.1 | 0.1 | 4 |
| wma.wma, 806 MB | healthy | cut | unsupported: cutting asf | 0.0 | 1.9 | 1.1 | 0.0 | 0.9 | 0.0 | 0 |
| wma.wma, 806 MB | healthy | write tags |  | 1.2 | 7.9 | 5.5 | 0.0 | 3.4 | 2.6 | 29 |
| wma.wma, 817 MB | damaged | probe |  | 0.0 | 1.2 | 1.1 | 1.2 | 0.3 | 0.2 | 0 |
| wma.wma, 817 MB | damaged | overview |  | 0.0 | 1.3 | 0.9 | 1.2 | 0.6 | 0.6 | 0 |
| wma.wma, 817 MB | damaged | read | unsupported: the codec wmav2 | 0.0 | 0.1 | 0.1 | 0.1 | 0.8 | 0.3 | 0 |
| wma.wma, 817 MB | damaged | check | unsupported | 1.3 | 3.8 | 1.4 | 3.8 | 0.1 | 0.1 | 4 |
| wma.wma, 817 MB | damaged | hash coded |  | 3.3 | 4.2 | 3.1 | 4.2 | 1.6 | 0.0 | 4 |
| wma.wma, 817 MB | damaged | read tags |  | 0.0 | 2.2 | 2.2 | 1.9 | 0.3 | 0.0 | 0 |
| wma.wma, 817 MB | damaged | repair | unsupported | 1.3 | 4.0 | 3.0 | 0.0 | 0.1 | 0.0 | 16 |
| wma.wma, 735 MB | cut | probe |  | 0.0 | 1.5 | 1.1 | 1.5 | 0.5 | 0.1 | 0 |
| wma.wma, 735 MB | cut | overview |  | 0.0 | 1.5 | 0.9 | 1.3 | 1.9 | 0.1 | 0 |
| wma.wma, 735 MB | cut | read | unsupported: the codec wmav2 | 0.0 | 0.1 | 0.0 | 0.1 | 0.5 | 0.0 | 0 |
| wma.wma, 735 MB | cut | check | damaged | 1.3 | 3.5 | 2.2 | 3.5 | 2.3 | 2.3 | 21 |
| wma.wma, 735 MB | cut | hash coded |  | 2.8 | 3.6 | 2.3 | 3.6 | 0.1 | 0.0 | 4 |
| wma.wma, 735 MB | cut | read tags |  | 0.0 | 2.6 | 2.6 | 0.3 | 3.0 | 2.9 | 0 |
| wma.wma, 735 MB | cut | repair | unsupported | 1.3 | 3.9 | 3.4 | 0.0 | 1.9 | 1.8 | 11 |
| fingerprints | made up | compare |  | 0.3 | 5.6 | 3.2 | 0.0 | 6.2 | 3.1 | 213 |
| fingerprints | made up | index |  | 2.8 | 37.5 | 15.0 | 0.0 | 9.8 | 5.7 | 392 |
| fingerprints | made up | similar |  | 151.4 | 43.8 | 27.3 | 0.0 | 11.2 | 0.2 | 6007 |
