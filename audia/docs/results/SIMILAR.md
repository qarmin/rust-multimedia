# Similar sound

Written by `just similar`: how well fingerprints tell the same sound from another one. 32 pieces (6 made up melodies, the others are music and films that lie in `tmp/similar/originals/`) are compared with copies in other formats, cut, louder and with other sound around them, and with each other. "Right" is the number of pairs with the verdict of `Shared::relation` that belongs to the kind in front of the colon, with the default limits of `CompareOptions` and `RelationLimits`. The share is that of the shorter file which was found in the other one, the difference that of the longest common part in bits of 32, both for the worst tenth of the pairs and for the one in the middle. The columns of rusty-chromaprint are its `preset_test1`, as czkawka uses it, with the same rule for the verdict made of its segments of at least 5 s and a score below 10.

| pair | pairs | right | share | difference | right, rusty-chromaprint | share |
|---|---|---|---|---|---|---|
| same: MP3 64 kbit/s | 32 | 32 | 1.00 / 1.00 | 0.47 / 0.28 | 32 | 1.00 / 1.00 |
| same: AAC 96 kbit/s | 32 | 32 | 1.00 / 1.00 | 0.60 / 0.33 | 32 | 1.00 / 1.00 |
| same: Opus 24 kbit/s | 32 | 32 | 1.00 / 1.00 | 1.67 / 0.84 | 32 | 1.00 / 1.00 |
| same: MP3 24 kbit/s, mono, 22 kHz | 32 | 32 | 1.00 / 1.00 | 0.77 / 0.53 | 32 | 1.00 / 1.00 |
| same: mono, 8 kHz | 32 | 32 | 1.00 / 1.00 | 0.49 / 0.17 | 32 | 0.98 / 1.00 |
| same: 12 dB louder, clipped | 32 | 32 | 1.00 / 1.00 | 0.32 / 0.16 | 32 | 1.00 / 1.00 |
| same: 25 dB quieter | 32 | 32 | 0.99 / 1.00 | 0.77 / 0.19 | 31 | 0.89 / 1.00 |
| same: more bass and treble | 32 | 31 | 1.00 / 1.00 | 4.88 / 4.01 | 28 | 0.73 / 1.00 |
| same: 3 % less at both ends | 32 | 32 | 1.00 / 1.00 | 2.00 / 1.08 | 32 | 1.00 / 1.00 |
| same: other sound over it, 20 dB quieter | 32 | 28 | 0.74 / 1.00 | 1.41 / 0.64 | 27 | 0.73 / 0.99 |
| same: other sound over it, 12 dB quieter | 32 | 26 | 0.67 / 1.00 | 3.26 / 1.46 | 22 | 0.49 / 0.86 |
| same: other sound over it, 6 dB quieter | 32 | 20 | 0.48 / 0.88 | 5.24 / 2.79 | 11 | 0.27 / 0.73 |
| contained: without the first 40 % | 32 | 32 | 1.00 / 1.00 | 3.15 / 1.63 | 32 | 0.99 / 1.00 |
| contained: without the last 40 % | 32 | 32 | 1.00 / 1.00 | 0.24 / 0.14 | 32 | 1.00 / 1.00 |
| contained: 15 s of the middle | 32 | 32 | 1.00 / 1.00 | 2.41 / 1.08 | 32 | 1.00 / 1.00 |
| contained: other sound around | 32 | 32 | 1.00 / 1.00 | 1.76 / 1.50 | 32 | 1.00 / 1.00 |
| part: half of it, then other sound | 32 | 32 | 0.50 / 0.52 | 0.75 / 0.52 | 32 | 0.49 / 0.50 |
| part: 15 s in front of another sound | 32 | 32 | 0.24 / 0.46 | 2.43 / 2.20 | 32 | 0.23 / 0.44 |
| different: two pieces | 496 | 496 | 0.00 / 0.00 | - | 496 | 0.00 / 0.00 |
| different: a long silence in both | 32 | 32 | 0.00 / 0.00 | - | 0 | 0.67 / 0.67 |
| different: both as MP3 with 24 kbit/s | 32 | 32 | 0.00 / 0.00 | - | 32 | 0.00 / 0.00 |
