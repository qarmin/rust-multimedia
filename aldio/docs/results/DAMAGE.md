# Damage

Written by `just damage`: one file of every format with 2.5 seconds of stereo, damaged 25 times in each way at random places that are the same in every run. Everything is decoded by ffmpeg, so that the numbers do not depend on the decoders of aldio.

- "damaged": files that ffmpeg decodes to another sound than before, or not without a message. The others are left out.
- "aldio", "ffmpeg": who finds the damage, `aldio check` or `ffmpeg -v error` by any message.
- "sound before", "sound after": share of the sound that is right and at its right time, counted from the start or from the end, played as it is and after `aldio repair`; silent places are left out. What `check` does not find is not repaired and counts unchanged.
- "still bad": repaired files about which one of the two programs still complains, and damage that was found but gave no new file.

The file of Ogg Vorbis is so short that a quarter of it are headers, without which nothing can be played, and that every page holds a second of sound.

Bytes of plain PCM carry no checksum, so a change inside of the sound cannot be found by anybody.

## wav pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 25 | 0% | 0% | 99% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 44% | 71% | 71% | 0 |
| end missing | 25 | 100% | 52% | 64% | 64% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 7 | 43% | 100% | 0% | 43% | 0 |

## rf64 pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 20 | 0% | 0% | 99% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 72% | 57% | 57% | 0 |
| end missing | 25 | 100% | 72% | 71% | 71% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 9 | 56% | 100% | 0% | 56% | 0 |

## wave64 pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 25 | 0% | 0% | 99% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 44% | 67% | 67% | 0 |
| end missing | 25 | 100% | 56% | 71% | 71% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 24 | 29% | 100% | 0% | 29% | 0 |

## aiff pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 18 | 0% | 0% | 99% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 64% | 62% | 62% | 0 |
| end missing | 25 | 100% | 60% | 70% | 70% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 19 | 47% | 47% | 26% | 74% | 0 |

## aiff-c pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 15 | 0% | 0% | 99% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 84% | 60% | 60% | 0 |
| end missing | 25 | 100% | 72% | 65% | 65% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 12 | 58% | 67% | 0% | 50% | 1 |

## au pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 22 | 0% | 0% | 99% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 56% | 67% | 67% | 0 |
| end missing | 25 | 100% | 44% | 63% | 63% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 20 | 15% | 35% | 65% | 70% | 0 |

## flac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 8% | 98% | 100% | 0 |
| 16 random bytes | 23 | 100% | 52% | 87% | 99% | 0 |
| 1000 zeros | 24 | 100% | 75% | 83% | 98% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 70% | 97% | 0 |
| end missing | 25 | 100% | 100% | 58% | 58% | 0 |
| start missing | 25 | 100% | 100% | 91% | 91% | 0 |
| a byte of the first 64 | 11 | 91% | 100% | 64% | 91% | 0 |

## mpeg layer 2

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 4% | 0% | 100% | 100% | 0 |
| 1000 zeros | 25 | 100% | 100% | 67% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 96% | 92% | 70% | 71% | 0 |
| end missing | 25 | 100% | 0% | 61% | 60% | 0 |
| start missing | 25 | 0% | 0% | 83% | 83% | 0 |
| a byte of the first 64 | 25 | 40% | 0% | 99% | 99% | 0 |

## mp3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 16 | 6% | 6% | 97% | 99% | 0 |
| 16 random bytes | 18 | 50% | 17% | 96% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 64% | 95% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 61% | 89% | 0 |
| end missing | 25 | 100% | 40% | 66% | 65% | 0 |
| start missing | 25 | 0% | 0% | 83% | 83% | 0 |
| a byte of the first 64 | 5 | 20% | 20% | 80% | 80% | 0 |

## mp3 low rates

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 19 | 26% | 0% | 96% | 97% | 0 |
| 16 random bytes | 24 | 62% | 12% | 89% | 94% | 0 |
| 1000 zeros | 25 | 100% | 84% | 69% | 84% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 92% | 48% | 68% | 0 |
| end missing | 24 | 100% | 50% | 73% | 73% | 0 |
| start missing | 25 | 0% | 0% | 88% | 88% | 0 |
| a byte of the first 64 | 4 | 25% | 0% | 100% | 100% | 0 |

## ogg vorbis

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 100% | 38% | 100% | 0 |
| 16 random bytes | 25 | 100% | 100% | 39% | 39% | 9 |
| 1000 zeros | 25 | 100% | 100% | 40% | 40% | 8 |
| 1000 to 5000 bytes missing | 25 | 100% | 92% | 26% | 26% | 11 |
| end missing | 25 | 100% | 60% | 24% | 24% | 15 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 25 | 100% | 100% | 0% | 96% | 1 |

## ogg flac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 100% | 54% | 100% | 0 |
| 16 random bytes | 25 | 100% | 100% | 55% | 95% | 0 |
| 1000 zeros | 25 | 100% | 100% | 55% | 95% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 72% | 58% | 88% | 0 |
| end missing | 25 | 100% | 16% | 49% | 64% | 0 |
| start missing | 25 | 100% | 100% | 0% | 81% | 0 |
| a byte of the first 64 | 25 | 100% | 100% | 0% | 100% | 0 |

## aac adts

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 33% | 33% | 93% | 99% | 0 |
| 16 random bytes | 25 | 96% | 96% | 75% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 64% | 77% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 96% | 59% | 62% | 0 |
| end missing | 25 | 100% | 100% | 63% | 63% | 0 |
| start missing | 25 | 0% | 36% | 74% | 74% | 0 |
| a byte of the first 64 | 15 | 87% | 80% | 98% | 98% | 0 |

## mp4 aac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 50% | 50% | 88% | 99% | 0 |
| 16 random bytes | 25 | 88% | 88% | 76% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 62% | 93% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 81% | 0 |
| end missing | 25 | 100% | 100% | 0% | 66% | 0 |
| start missing | 25 | 100% | 100% | 0% | 88% | 0 |
| a byte of the first 64 | 8 | 100% | 100% | 25% | 100% | 0 |

## he-aac adts

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 42% | 50% | 87% | 92% | 4 |
| 16 random bytes | 25 | 72% | 80% | 77% | 90% | 5 |
| 1000 zeros | 25 | 100% | 100% | 51% | 76% | 7 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 47% | 47% | 8 |
| end missing | 25 | 100% | 96% | 66% | 67% | 0 |
| start missing | 25 | 0% | 48% | 40% | 40% | 0 |
| a byte of the first 64 | 19 | 63% | 58% | 75% | 79% | 0 |

## mp4 he-aac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 50% | 54% | 80% | 94% | 2 |
| 16 random bytes | 25 | 92% | 96% | 72% | 87% | 9 |
| 1000 zeros | 25 | 100% | 100% | 56% | 81% | 9 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 59% | 4 |
| end missing | 25 | 100% | 100% | 0% | 0% | 0 |
| start missing | 25 | 100% | 100% | 0% | 57% | 0 |
| a byte of the first 64 | 7 | 100% | 100% | 20% | 71% | 2 |

## matroska he-aac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 20 | 100% | 45% | 85% | 100% | 0 |
| 16 random bytes | 24 | 100% | 75% | 72% | 89% | 7 |
| 1000 zeros | 25 | 100% | 100% | 38% | 73% | 9 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 34% | 65% | 3 |
| end missing | 25 | 100% | 100% | 61% | 61% | 0 |
| start missing | 25 | 100% | 100% | 0% | 66% | 0 |
| a byte of the first 64 | 16 | 88% | 100% | 69% | 94% | 0 |

## flv he-aac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 46% | 42% | 87% | 94% | 1 |
| 16 random bytes | 25 | 80% | 96% | 75% | 89% | 9 |
| 1000 zeros | 25 | 100% | 100% | 58% | 80% | 12 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 49% | 71% | 12 |
| end missing | 25 | 100% | 100% | 63% | 63% | 0 |
| start missing | 25 | 100% | 100% | 0% | 67% | 0 |
| a byte of the first 64 | 3 | 33% | 100% | 100% | 100% | 0 |

## mpeg-ts he-aac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 20 | 60% | 70% | 87% | 92% | 4 |
| 16 random bytes | 20 | 85% | 85% | 69% | 86% | 5 |
| 1000 zeros | 25 | 88% | 88% | 60% | 82% | 5 |
| 1000 to 5000 bytes missing | 25 | 100% | 80% | 50% | 65% | 7 |
| end missing | 25 | 100% | 76% | 67% | 67% | 0 |
| start missing | 24 | 92% | 0% | 49% | 49% | 0 |
| a byte of the first 64 | 0 | | | | | |

## mp4 aac fragments

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 46% | 46% | 90% | 99% | 0 |
| 16 random bytes | 25 | 72% | 72% | 82% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 70% | 93% | 0 |
| 1000 to 5000 bytes missing | 25 | 96% | 96% | 47% | 86% | 0 |
| end missing | 25 | 100% | 100% | 58% | 61% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 4 | 75% | 75% | 25% | 100% | 0 |

## mp4 flac fragments

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 4% | 97% | 95% | 0 |
| 16 random bytes | 25 | 100% | 44% | 86% | 95% | 0 |
| 1000 zeros | 25 | 100% | 100% | 73% | 94% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 54% | 93% | 0 |
| end missing | 25 | 100% | 100% | 62% | 62% | 0 |
| start missing | 25 | 80% | 100% | 0% | 61% | 0 |
| a byte of the first 64 | 7 | 100% | 100% | 0% | 100% | 0 |

## mp4 opus fragments

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 23 | 0% | 0% | 99% | 99% | 0 |
| 16 random bytes | 24 | 4% | 4% | 97% | 99% | 0 |
| 1000 zeros | 25 | 100% | 4% | 71% | 91% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 49% | 84% | 0 |
| end missing | 24 | 100% | 92% | 64% | 67% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 5 | 100% | 80% | 0% | 100% | 0 |

## mp4 vorbis

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 23 | 35% | 43% | 61% | 61% | 8 |
| 16 random bytes | 25 | 28% | 68% | 77% | 77% | 7 |
| 1000 zeros | 25 | 28% | 28% | 45% | 45% | 7 |
| 1000 to 5000 bytes missing | 25 | 100% | 96% | 0% | 0% | 25 |
| end missing | 25 | 100% | 100% | 0% | 0% | 25 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 15 | 60% | 73% | 40% | 40% | 9 |

## mp4 alac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 56% | 20% | 95% | 97% | 0 |
| 16 random bytes | 25 | 76% | 64% | 84% | 96% | 0 |
| 1000 zeros | 25 | 80% | 80% | 74% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 94% | 0 |
| end missing | 25 | 100% | 100% | 0% | 58% | 0 |
| start missing | 25 | 100% | 100% | 0% | 79% | 0 |
| a byte of the first 64 | 14 | 100% | 43% | 61% | 97% | 0 |

## mp4 flac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 16% | 96% | 100% | 0 |
| 16 random bytes | 25 | 100% | 44% | 90% | 95% | 0 |
| 1000 zeros | 25 | 100% | 100% | 72% | 94% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 94% | 0 |
| end missing | 25 | 100% | 100% | 0% | 68% | 0 |
| start missing | 25 | 100% | 100% | 0% | 80% | 0 |
| a byte of the first 64 | 15 | 100% | 40% | 57% | 97% | 0 |

## mp4 mp3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 21 | 14% | 0% | 100% | 99% | 0 |
| 16 random bytes | 21 | 52% | 33% | 89% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 59% | 95% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 88% | 0 |
| end missing | 25 | 100% | 100% | 0% | 63% | 0 |
| start missing | 25 | 100% | 100% | 83% | 83% | 0 |
| a byte of the first 64 | 13 | 85% | 62% | 53% | 99% | 0 |

## matroska flac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 100% | 4% | 97% | 100% | 0 |
| 16 random bytes | 25 | 100% | 72% | 82% | 95% | 0 |
| 1000 zeros | 25 | 100% | 100% | 65% | 95% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 59% | 94% | 0 |
| end missing | 25 | 100% | 100% | 62% | 62% | 0 |
| start missing | 25 | 100% | 100% | 0% | 83% | 0 |
| a byte of the first 64 | 17 | 76% | 100% | 35% | 88% | 0 |

## matroska pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 100% | 0% | 100% | 100% | 0 |
| 1000 zeros | 20 | 100% | 5% | 98% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 52% | 95% | 0 |
| end missing | 25 | 100% | 100% | 66% | 66% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 15 | 93% | 100% | 53% | 93% | 0 |

## webm opus

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 0% | 0% | 99% | 99% | 0 |
| 16 random bytes | 25 | 12% | 12% | 93% | 99% | 0 |
| 1000 zeros | 25 | 100% | 100% | 45% | 93% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 46% | 88% | 0 |
| end missing | 25 | 100% | 100% | 66% | 66% | 0 |
| start missing | 25 | 100% | 100% | 0% | 87% | 0 |
| a byte of the first 64 | 9 | 67% | 100% | 44% | 89% | 0 |

## webm opus speech

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 23 | 4% | 9% | 83% | 85% | 0 |
| 16 random bytes | 25 | 52% | 52% | 58% | 79% | 0 |
| 1000 zeros | 25 | 100% | 100% | 34% | 62% | 1 |
| 1000 to 5000 bytes missing | 25 | 96% | 100% | 27% | 59% | 0 |
| end missing | 25 | 100% | 100% | 55% | 55% | 0 |
| start missing | 25 | 100% | 100% | 0% | 74% | 0 |
| a byte of the first 64 | 15 | 67% | 100% | 60% | 100% | 0 |

## webm vorbis

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 23 | 9% | 17% | 81% | 81% | 2 |
| 16 random bytes | 25 | 36% | 68% | 75% | 82% | 6 |
| 1000 zeros | 25 | 100% | 100% | 40% | 67% | 6 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 29% | 53% | 6 |
| end missing | 25 | 100% | 100% | 59% | 59% | 1 |
| start missing | 25 | 100% | 100% | 0% | 4% | 24 |
| a byte of the first 64 | 18 | 78% | 100% | 56% | 94% | 0 |

## caf pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 20 | 0% | 0% | 99% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 80% | 50% | 50% | 0 |
| end missing | 25 | 100% | 76% | 65% | 65% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 14 | 29% | 100% | 0% | 0% | 4 |

## caf alac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 48% | 24% | 92% | 94% | 1 |
| 16 random bytes | 25 | 76% | 72% | 87% | 97% | 0 |
| 1000 zeros | 25 | 88% | 88% | 77% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 94% | 0 |
| end missing | 25 | 100% | 100% | 0% | 53% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 12 | 33% | 100% | 0% | 0% | 4 |

## wav adpcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 0% | 0% | 99% | 99% | 0 |
| 16 random bytes | 25 | 0% | 0% | 99% | 99% | 0 |
| 1000 zeros | 22 | 0% | 0% | 98% | 98% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 96% | 46% | 96% | 0 |
| end missing | 25 | 100% | 0% | 62% | 62% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 11 | 27% | 100% | 0% | 0% | 2 |

## mov adpcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 22 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 8% | 8% | 98% | 100% | 0 |
| 1000 zeros | 22 | 0% | 0% | 99% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 58% | 0 |
| end missing | 25 | 100% | 100% | 0% | 0% | 25 |
| start missing | 25 | 100% | 100% | 0% | 85% | 0 |
| a byte of the first 64 | 16 | 25% | 25% | 81% | 100% | 0 |

## caf adpcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 23 | 0% | 0% | 72% | 72% | 0 |
| 16 random bytes | 25 | 16% | 16% | 75% | 78% | 0 |
| 1000 zeros | 17 | 0% | 0% | 80% | 80% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 58% | 58% | 0 |
| end missing | 25 | 100% | 100% | 64% | 64% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 16 | 62% | 100% | 0% | 0% | 10 |

## aiff-c adpcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 69% | 69% | 0 |
| 16 random bytes | 25 | 28% | 28% | 72% | 78% | 0 |
| 1000 zeros | 22 | 0% | 0% | 65% | 65% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 61% | 61% | 0 |
| end missing | 25 | 100% | 100% | 69% | 69% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 11 | 27% | 91% | 0% | 0% | 3 |

## ogg opus

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 100% | 53% | 100% | 0 |
| 16 random bytes | 25 | 100% | 100% | 56% | 63% | 0 |
| 1000 zeros | 25 | 100% | 100% | 49% | 59% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 96% | 43% | 51% | 1 |
| end missing | 25 | 100% | 24% | 39% | 39% | 6 |
| start missing | 25 | 100% | 100% | 0% | 55% | 0 |
| a byte of the first 64 | 25 | 100% | 100% | 0% | 96% | 1 |

## ogg opus speech

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 100% | 53% | 100% | 0 |
| 16 random bytes | 25 | 100% | 96% | 55% | 57% | 0 |
| 1000 zeros | 25 | 100% | 100% | 40% | 40% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 80% | 37% | 39% | 1 |
| end missing | 25 | 100% | 20% | 51% | 51% | 5 |
| start missing | 25 | 100% | 100% | 0% | 54% | 1 |
| a byte of the first 64 | 25 | 100% | 100% | 0% | 100% | 0 |

## caf opus speech

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 8% | 8% | 82% | 89% | 0 |
| 16 random bytes | 25 | 48% | 48% | 62% | 76% | 0 |
| 1000 zeros | 25 | 100% | 16% | 40% | 50% | 4 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 51% | 5 |
| end missing | 25 | 100% | 100% | 0% | 0% | 25 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 13 | 54% | 100% | 15% | 15% | 7 |

## ac-3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 23 | 100% | 17% | 100% | 98% | 0 |
| 16 random bytes | 25 | 100% | 28% | 99% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 70% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 65% | 66% | 0 |
| end missing | 25 | 100% | 100% | 63% | 63% | 0 |
| start missing | 25 | 0% | 100% | 83% | 83% | 0 |
| a byte of the first 64 | 24 | 100% | 67% | 94% | 97% | 0 |

## e-ac-3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 16% | 98% | 98% | 0 |
| 16 random bytes | 25 | 100% | 36% | 98% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 73% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 65% | 65% | 0 |
| end missing | 25 | 100% | 100% | 72% | 72% | 0 |
| start missing | 25 | 0% | 100% | 80% | 80% | 0 |
| a byte of the first 64 | 24 | 100% | 62% | 98% | 96% | 0 |

## mp4 ac-3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 100% | 4% | 100% | 98% | 0 |
| 16 random bytes | 25 | 100% | 32% | 98% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 71% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 94% | 0 |
| end missing | 25 | 100% | 100% | 0% | 60% | 0 |
| start missing | 25 | 100% | 100% | 20% | 84% | 0 |
| a byte of the first 64 | 15 | 100% | 87% | 59% | 92% | 0 |

## mp4 e-ac-3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 4% | 100% | 97% | 0 |
| 16 random bytes | 25 | 96% | 24% | 94% | 94% | 0 |
| 1000 zeros | 25 | 100% | 100% | 75% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 91% | 0 |
| end missing | 25 | 100% | 100% | 0% | 68% | 0 |
| start missing | 25 | 100% | 100% | 0% | 78% | 0 |
| a byte of the first 64 | 11 | 100% | 91% | 35% | 90% | 1 |

## matroska ac-3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 23 | 100% | 13% | 99% | 100% | 0 |
| 16 random bytes | 24 | 100% | 42% | 95% | 98% | 0 |
| 1000 zeros | 25 | 96% | 100% | 44% | 92% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 60% | 93% | 0 |
| end missing | 25 | 100% | 100% | 63% | 63% | 0 |
| start missing | 25 | 100% | 100% | 0% | 85% | 0 |
| a byte of the first 64 | 11 | 82% | 100% | 36% | 91% | 0 |

## matroska e-ac-3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 17 | 100% | 18% | 99% | 100% | 0 |
| 16 random bytes | 25 | 100% | 28% | 99% | 97% | 0 |
| 1000 zeros | 25 | 100% | 100% | 52% | 92% | 1 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 61% | 94% | 0 |
| end missing | 25 | 100% | 100% | 64% | 64% | 0 |
| start missing | 25 | 100% | 100% | 0% | 83% | 0 |
| a byte of the first 64 | 14 | 93% | 100% | 29% | 100% | 0 |

## truehd

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 100% | 98% | 99% | 0 |
| 16 random bytes | 25 | 100% | 96% | 91% | 99% | 0 |
| 1000 zeros | 25 | 100% | 92% | 74% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 96% | 72% | 99% | 0 |
| end missing | 25 | 96% | 0% | 73% | 73% | 0 |
| start missing | 25 | 0% | 0% | 85% | 85% | 0 |
| a byte of the first 64 | 25 | 48% | 84% | 99% | 99% | 0 |

## mlp

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 88% | 92% | 99% | 0 |
| 16 random bytes | 25 | 100% | 92% | 83% | 99% | 0 |
| 1000 zeros | 25 | 100% | 100% | 79% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 92% | 72% | 98% | 0 |
| end missing | 25 | 100% | 0% | 63% | 63% | 0 |
| start missing | 25 | 0% | 0% | 82% | 82% | 0 |
| a byte of the first 64 | 25 | 44% | 84% | 99% | 99% | 0 |

## matroska truehd

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 100% | 96% | 92% | 100% | 0 |
| 16 random bytes | 25 | 100% | 88% | 67% | 99% | 0 |
| 1000 zeros | 25 | 100% | 100% | 59% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 53% | 98% | 0 |
| end missing | 25 | 100% | 100% | 68% | 68% | 0 |
| start missing | 25 | 100% | 100% | 0% | 84% | 0 |
| a byte of the first 64 | 16 | 100% | 100% | 38% | 100% | 0 |

## ogg speex

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 100% | 40% | 100% | 0 |
| 16 random bytes | 25 | 100% | 88% | 47% | 65% | 0 |
| 1000 zeros | 25 | 100% | 96% | 34% | 42% | 1 |
| 1000 to 5000 bytes missing | 25 | 100% | 76% | 40% | 45% | 1 |
| end missing | 25 | 96% | 0% | 52% | 52% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 25 | 100% | 100% | 0% | 92% | 2 |

## flv speex

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 15 | 40% | 40% | 81% | 89% | 0 |
| 16 random bytes | 25 | 100% | 92% | 52% | 52% | 0 |
| 1000 zeros | 25 | 100% | 100% | 45% | 45% | 2 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 45% | 46% | 0 |
| end missing | 25 | 68% | 44% | 73% | 73% | 0 |
| start missing | 25 | 100% | 100% | 0% | 43% | 0 |
| a byte of the first 64 | 5 | 40% | 100% | 80% | 100% | 0 |

## sbc

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 48% | 48% | 84% | 100% | 0 |
| 16 random bytes | 25 | 76% | 76% | 73% | 100% | 0 |
| 1000 zeros | 25 | 100% | 100% | 55% | 97% | 0 |
| 1000 to 5000 bytes missing | 25 | 96% | 96% | 51% | 68% | 0 |
| end missing | 25 | 92% | 4% | 71% | 71% | 0 |
| start missing | 25 | 0% | 92% | 7% | 7% | 0 |
| a byte of the first 64 | 25 | 48% | 48% | 96% | 100% | 0 |

## flv nellymoser

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 4% | 12% | 98% | 99% | 0 |
| 16 random bytes | 25 | 36% | 24% | 86% | 97% | 0 |
| 1000 zeros | 25 | 100% | 100% | 65% | 90% | 0 |
| 1000 to 5000 bytes missing | 25 | 96% | 96% | 64% | 84% | 0 |
| end missing | 25 | 96% | 84% | 60% | 60% | 0 |
| start missing | 25 | 100% | 100% | 0% | 73% | 0 |
| a byte of the first 64 | 7 | 71% | 100% | 43% | 100% | 0 |

## wav dfpwm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 89% | 89% | 0 |
| 16 random bytes | 25 | 4% | 8% | 79% | 79% | 1 |
| 1000 zeros | 25 | 8% | 8% | 46% | 46% | 2 |
| 1000 to 5000 bytes missing | 25 | 100% | 8% | 50% | 50% | 2 |
| end missing | 25 | 100% | 0% | 67% | 67% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 12 | 33% | 100% | 0% | 0% | 4 |

## wavpack

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 52% | 86% | 94% | 0 |
| 16 random bytes | 25 | 100% | 92% | 67% | 90% | 0 |
| 1000 zeros | 25 | 100% | 84% | 69% | 88% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 39% | 63% | 0 |
| end missing | 25 | 100% | 100% | 50% | 62% | 0 |
| start missing | 25 | 100% | 100% | 0% | 67% | 0 |
| a byte of the first 64 | 21 | 90% | 86% | 61% | 73% | 1 |

## adx

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 4% | 0% | 97% | 99% | 0 |
| 16 random bytes | 25 | 56% | 0% | 73% | 99% | 0 |
| 1000 zeros | 20 | 0% | 0% | 98% | 98% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 4% | 55% | 55% | 0 |
| end missing | 25 | 100% | 0% | 70% | 70% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 15 | 7% | 27% | 53% | 59% | 0 |

## wav g.722

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 23 | 0% | 0% | 96% | 96% | 0 |
| 16 random bytes | 25 | 0% | 0% | 89% | 89% | 0 |
| 1000 zeros | 25 | 0% | 0% | 78% | 78% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 0% | 64% | 64% | 0 |
| end missing | 25 | 100% | 0% | 62% | 62% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 15 | 53% | 100% | 0% | 0% | 8 |

## flv mp3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 20 | 15% | 0% | 98% | 98% | 0 |
| 16 random bytes | 14 | 57% | 21% | 95% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 65% | 95% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 67% | 90% | 0 |
| end missing | 25 | 100% | 100% | 60% | 59% | 0 |
| start missing | 25 | 100% | 100% | 0% | 80% | 0 |
| a byte of the first 64 | 6 | 100% | 100% | 0% | 100% | 0 |

## flv aac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 28% | 32% | 93% | 99% | 0 |
| 16 random bytes | 25 | 92% | 92% | 74% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 75% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 73% | 92% | 0 |
| end missing | 25 | 100% | 100% | 61% | 61% | 0 |
| start missing | 25 | 100% | 100% | 0% | 84% | 0 |
| a byte of the first 64 | 4 | 75% | 100% | 50% | 100% | 0 |

## flv opus

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 0% | 4% | 100% | 100% | 0 |
| 16 random bytes | 24 | 8% | 4% | 97% | 99% | 0 |
| 1000 zeros | 25 | 100% | 100% | 71% | 93% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 74% | 89% | 0 |
| end missing | 25 | 100% | 92% | 62% | 62% | 0 |
| start missing | 25 | 100% | 100% | 0% | 87% | 0 |
| a byte of the first 64 | 5 | 80% | 100% | 40% | 100% | 0 |

## flv adpcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 22 | 0% | 0% | 98% | 98% | 0 |
| 16 random bytes | 25 | 0% | 0% | 98% | 98% | 0 |
| 1000 zeros | 21 | 29% | 29% | 91% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 77% | 95% | 0 |
| end missing | 25 | 100% | 100% | 65% | 64% | 0 |
| start missing | 25 | 100% | 100% | 0% | 82% | 0 |
| a byte of the first 64 | 5 | 80% | 100% | 60% | 100% | 0 |

## flv pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 18 | 11% | 11% | 92% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 95% | 96% | 0 |
| end missing | 25 | 100% | 100% | 76% | 75% | 0 |
| start missing | 25 | 100% | 100% | 0% | 82% | 0 |
| a byte of the first 64 | 7 | 57% | 100% | 57% | 100% | 0 |

## wav mp3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 16 | 12% | 0% | 100% | 99% | 0 |
| 16 random bytes | 24 | 38% | 0% | 99% | 99% | 0 |
| 1000 zeros | 25 | 100% | 100% | 73% | 95% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 68% | 89% | 0 |
| end missing | 25 | 100% | 8% | 66% | 66% | 0 |
| start missing | 24 | 0% | 0% | 85% | 85% | 0 |
| a byte of the first 64 | 10 | 90% | 100% | 10% | 100% | 0 |

## wav ac-3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 22 | 100% | 9% | 100% | 98% | 0 |
| 16 random bytes | 25 | 100% | 16% | 98% | 98% | 0 |
| 1000 zeros | 25 | 100% | 100% | 74% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 69% | 92% | 0 |
| end missing | 25 | 100% | 100% | 74% | 74% | 0 |
| start missing | 25 | 0% | 100% | 84% | 84% | 0 |
| a byte of the first 64 | 14 | 43% | 100% | 43% | 43% | 6 |

## wav yamaha adpcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 22 | 0% | 0% | 78% | 78% | 0 |
| 16 random bytes | 25 | 0% | 0% | 69% | 69% | 0 |
| 1000 zeros | 25 | 0% | 0% | 64% | 64% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 0% | 48% | 48% | 0 |
| end missing | 25 | 100% | 0% | 61% | 61% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 10 | 80% | 100% | 0% | 0% | 8 |

## wave64 adpcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 23 | 0% | 0% | 99% | 99% | 0 |
| 16 random bytes | 25 | 0% | 0% | 99% | 99% | 0 |
| 1000 zeros | 19 | 0% | 0% | 98% | 98% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 58% | 96% | 0 |
| end missing | 25 | 100% | 4% | 67% | 67% | 0 |
| start missing | 25 | 0% | 100% | 0% | 0% | 0 |
| a byte of the first 64 | 19 | 37% | 100% | 0% | 0% | 7 |

## mpeg-ts mp2

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 19 | 11% | 5% | 99% | 100% | 0 |
| 16 random bytes | 20 | 15% | 10% | 97% | 100% | 0 |
| 1000 zeros | 25 | 100% | 88% | 72% | 98% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 96% | 68% | 95% | 0 |
| end missing | 25 | 100% | 0% | 70% | 70% | 0 |
| start missing | 23 | 91% | 0% | 77% | 77% | 0 |
| a byte of the first 64 | 0 | | | | | |

## mpeg-ts ac-3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 21 | 100% | 19% | 99% | 98% | 0 |
| 16 random bytes | 19 | 100% | 53% | 98% | 98% | 0 |
| 1000 zeros | 25 | 100% | 80% | 73% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 92% | 64% | 71% | 93% | 0 |
| end missing | 25 | 96% | 76% | 62% | 62% | 0 |
| start missing | 24 | 96% | 0% | 83% | 83% | 0 |
| a byte of the first 64 | 0 | | | | | |

## mpeg-ts aac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 14 | 43% | 43% | 88% | 99% | 0 |
| 16 random bytes | 18 | 94% | 94% | 71% | 98% | 1 |
| 1000 zeros | 25 | 100% | 84% | 68% | 97% | 0 |
| 1000 to 5000 bytes missing | 25 | 96% | 88% | 68% | 92% | 0 |
| end missing | 25 | 100% | 100% | 62% | 62% | 0 |
| start missing | 25 | 88% | 0% | 82% | 82% | 0 |
| a byte of the first 64 | 0 | | | | | |

## mpeg-ts latm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 20 | 20% | 20% | 95% | 99% | 0 |
| 16 random bytes | 24 | 79% | 79% | 79% | 98% | 0 |
| 1000 zeros | 25 | 96% | 84% | 71% | 90% | 0 |
| 1000 to 5000 bytes missing | 25 | 96% | 80% | 73% | 91% | 0 |
| end missing | 25 | 100% | 80% | 59% | 59% | 0 |
| start missing | 23 | 91% | 0% | 82% | 76% | 0 |
| a byte of the first 64 | 0 | | | | | |

## mpeg-ts studio pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 20 | 5% | 5% | 99% | 100% | 0 |
| 16 random bytes | 25 | 20% | 20% | 95% | 99% | 0 |
| 1000 zeros | 25 | 100% | 96% | 69% | 97% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 96% | 76% | 96% | 0 |
| end missing | 25 | 100% | 100% | 68% | 68% | 0 |
| start missing | 25 | 100% | 0% | 82% | 82% | 0 |
| a byte of the first 64 | 0 | | | | | |

## mpeg-ts opus

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 15 | 7% | 7% | 98% | 98% | 0 |
| 16 random bytes | 22 | 27% | 27% | 94% | 97% | 0 |
| 1000 zeros | 25 | 100% | 64% | 71% | 87% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 92% | 68% | 84% | 0 |
| end missing | 25 | 100% | 64% | 66% | 66% | 0 |
| start missing | 25 | 100% | 0% | 84% | 84% | 0 |
| a byte of the first 64 | 0 | | | | | |

## program stream mp2

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 4% | 0% | 100% | 100% | 0 |
| 16 random bytes | 24 | 8% | 4% | 99% | 100% | 0 |
| 1000 zeros | 24 | 100% | 100% | 65% | 97% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 64% | 92% | 0 |
| end missing | 25 | 100% | 4% | 74% | 74% | 0 |
| start missing | 25 | 100% | 100% | 81% | 81% | 0 |
| a byte of the first 64 | 15 | 80% | 33% | 96% | 97% | 0 |

## program stream ac-3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 23 | 100% | 22% | 99% | 98% | 0 |
| 16 random bytes | 23 | 100% | 35% | 98% | 98% | 0 |
| 1000 zeros | 25 | 100% | 96% | 73% | 95% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 69% | 90% | 0 |
| end missing | 25 | 100% | 100% | 69% | 69% | 0 |
| start missing | 23 | 100% | 100% | 83% | 83% | 0 |
| a byte of the first 64 | 0 | | | | | |

## program stream pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 23 | 35% | 0% | 89% | 98% | 0 |
| 1000 to 5000 bytes missing | 25 | 92% | 0% | 75% | 92% | 0 |
| end missing | 24 | 100% | 0% | 72% | 72% | 0 |
| start missing | 25 | 92% | 0% | 79% | 79% | 0 |
| a byte of the first 64 | 0 | | | | | |

## avi pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 24 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 25 | 8% | 0% | 98% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 4% | 72% | 96% | 0 |
| end missing | 25 | 100% | 44% | 69% | 69% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 6 | 100% | 100% | 0% | 0% | 6 |

## avi adpcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 22 | 5% | 5% | 97% | 99% | 0 |
| 16 random bytes | 23 | 0% | 0% | 99% | 99% | 0 |
| 1000 zeros | 23 | 96% | 0% | 72% | 98% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 4% | 75% | 97% | 0 |
| end missing | 25 | 100% | 0% | 67% | 66% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 4 | 25% | 100% | 0% | 0% | 1 |

## avi mp3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 13 | 23% | 0% | 100% | 100% | 0 |
| 16 random bytes | 18 | 67% | 17% | 90% | 98% | 0 |
| 1000 zeros | 23 | 100% | 17% | 74% | 94% | 2 |
| 1000 to 5000 bytes missing | 25 | 100% | 12% | 68% | 90% | 0 |
| end missing | 23 | 100% | 39% | 67% | 67% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 6 | 50% | 100% | 0% | 0% | 3 |

## avi aac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 21 | 43% | 43% | 88% | 99% | 0 |
| 16 random bytes | 21 | 95% | 95% | 80% | 98% | 0 |
| 1000 zeros | 23 | 100% | 100% | 75% | 93% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 71% | 89% | 0 |
| end missing | 21 | 100% | 95% | 57% | 57% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 8 | 50% | 100% | 0% | 0% | 4 |

## avi ac-3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 22 | 100% | 5% | 100% | 98% | 0 |
| 16 random bytes | 23 | 100% | 35% | 99% | 98% | 0 |
| 1000 zeros | 20 | 100% | 35% | 75% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 72% | 73% | 90% | 0 |
| end missing | 25 | 100% | 100% | 58% | 58% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 8 | 38% | 100% | 0% | 0% | 3 |

## mov pcm

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 0% | 0% | 100% | 100% | 0 |
| 16 random bytes | 25 | 0% | 0% | 100% | 100% | 0 |
| 1000 zeros | 25 | 0% | 0% | 99% | 99% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 60% | 0 |
| end missing | 25 | 100% | 100% | 0% | 0% | 25 |
| start missing | 25 | 100% | 100% | 0% | 83% | 0 |
| a byte of the first 64 | 19 | 32% | 32% | 68% | 100% | 0 |

## mp4 opus

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 24 | 4% | 8% | 93% | 96% | 0 |
| 16 random bytes | 25 | 0% | 4% | 95% | 95% | 0 |
| 1000 zeros | 25 | 100% | 4% | 71% | 89% | 1 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 0% | 85% | 1 |
| end missing | 25 | 100% | 100% | 0% | 0% | 25 |
| start missing | 25 | 100% | 100% | 0% | 86% | 0 |
| a byte of the first 64 | 9 | 44% | 44% | 54% | 99% | 0 |

## matroska aac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 21 | 100% | 62% | 85% | 100% | 0 |
| 16 random bytes | 24 | 100% | 88% | 80% | 98% | 2 |
| 1000 zeros | 25 | 100% | 100% | 43% | 93% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 43% | 79% | 1 |
| end missing | 25 | 100% | 100% | 64% | 64% | 0 |
| start missing | 25 | 100% | 100% | 0% | 89% | 0 |
| a byte of the first 64 | 12 | 100% | 100% | 58% | 100% | 0 |

## matroska mp3

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 21 | 100% | 5% | 98% | 100% | 0 |
| 16 random bytes | 21 | 100% | 10% | 97% | 97% | 0 |
| 1000 zeros | 25 | 100% | 100% | 54% | 94% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 56% | 89% | 0 |
| end missing | 25 | 100% | 100% | 62% | 62% | 0 |
| start missing | 25 | 100% | 100% | 0% | 81% | 0 |
| a byte of the first 64 | 13 | 92% | 100% | 46% | 100% | 0 |

## matroska alac

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 16% | 96% | 100% | 0 |
| 16 random bytes | 25 | 100% | 48% | 91% | 97% | 0 |
| 1000 zeros | 25 | 100% | 88% | 73% | 96% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 53% | 94% | 0 |
| end missing | 25 | 100% | 100% | 57% | 57% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 11 | 100% | 100% | 36% | 100% | 0 |

## matroska wavpack

| damage | damaged | aldio | ffmpeg | sound before | sound after | still bad |
|---|---|---|---|---|---|---|
| one bit | 25 | 100% | 64% | 78% | 100% | 0 |
| 16 random bytes | 25 | 100% | 96% | 67% | 75% | 0 |
| 1000 zeros | 25 | 100% | 88% | 63% | 74% | 0 |
| 1000 to 5000 bytes missing | 25 | 100% | 100% | 40% | 74% | 0 |
| end missing | 25 | 100% | 100% | 45% | 45% | 0 |
| start missing | 25 | 100% | 100% | 0% | 0% | 25 |
| a byte of the first 64 | 15 | 93% | 100% | 40% | 100% | 0 |

Changes without any effect on ffmpeg: 1479, 251 of them are reported by aldio.
