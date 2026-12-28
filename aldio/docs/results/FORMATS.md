# Formats

Written by `just corpus`: files with many settings, sample rates and channels, made with ffmpeg and decoded by both programs. Each holds 2.5 seconds: a melody with attacks, a sweep, noise, a click in silence and a clipped tone. Lossless sound is right when every sample is the same, lossy sound when its length is the same and the difference to the decoder of ffmpeg is at least 40 dB below the sound. "intact" counts the files in which `check` finds nothing.

No free encoder of HE-AAC is at hand. `scripts/he_aac.py` adds random but legal descriptions of high frequencies (v1) and of stereo (v2) to AAC-LC of ffmpeg, so the sound is strange but uses most of the format. The first frame of v2, where ffmpeg begins the stereo in another way, makes its least ratio.

AC-3 fills lines without a value with noise, which every decoder makes in its own way, and in loud noise with many channels this is much. So the ratio is compared with the one between two runs of ffmpeg with different noise: it may be 3 dB less at most where that one is below 40 dB. "to other noise" is the least difference of the two ratios, near 0 when nothing but the noise differs.

Nellymoser gives lines without a value a random sign, so only the sizes of its lines are compared, not their signs. The decoders of ffmpeg for SBC and Speex (`libspeex`) make integers of 16 bits, so our sound is limited to their range before it is compared. In stereo `libspeex` lets sound beyond that range wrap around, which is heard as crackling, so those moments (up to 7 % of these loud files) are left out of the comparison of Speex.

| format | files | right | intact | least SNR |
|---|---|---|---|---|
| wav pcm | 144 | 144 | 144 |  |
| rf64 pcm | 84 | 84 | 84 |  |
| wave64 pcm | 96 | 96 | 96 |  |
| aiff pcm | 72 | 72 | 72 |  |
| aiff-c pcm | 90 | 90 | 90 |  |
| au pcm | 96 | 96 | 96 |  |
| flac | 108 | 108 | 108 |  |
| mpeg layer 2 | 9 | 9 | 9 | 120 dB |
| mp3 | 42 | 42 | 42 | 112 dB |
| mp3 low rates | 60 | 60 | 60 | 117 dB |
| ogg vorbis | 54 | 54 | 54 | 130 dB |
| ogg flac | 8 | 8 | 8 |  |
| aac adts | 27 | 27 | 27 | 136 dB |
| mp4 aac | 27 | 27 | 27 | 136 dB |
| he-aac adts | 2 | 2 | 2 | 63 dB |
| mp4 he-aac | 2 | 2 | 2 | 63 dB |
| matroska he-aac | 2 | 2 | 2 | 63 dB |
| flv he-aac | 2 | 2 | 2 | 63 dB |
| mpeg-ts he-aac | 2 | 2 | 2 | 63 dB |
| mp4 aac fragments | 4 | 4 | 4 | 136 dB |
| mp4 flac fragments | 4 | 4 | 4 |  |
| mp4 opus fragments | 10 | 10 | 10 | 101 dB |
| mp4 vorbis | 12 | 12 | 12 | 130 dB |
| mp4 alac | 8 | 8 | 8 |  |
| mp4 flac | 8 | 8 | 8 |  |
| mp4 mp3 | 4 | 4 | 4 | 114 dB |
| matroska flac | 8 | 8 | 8 |  |
| matroska pcm | 12 | 12 | 12 |  |
| webm opus | 18 | 18 | 18 | 101 dB |
| webm opus speech | 24 | 24 | 24 | 101 dB |
| webm vorbis | 12 | 12 | 12 | 130 dB |
| caf pcm | 16 | 16 | 16 |  |
| caf alac | 8 | 8 | 8 |  |
| wav adpcm | 12 | 12 | 12 | 54 dB |
| mov adpcm | 6 | 6 | 6 | inf dB |
| caf adpcm | 6 | 6 | 6 |  |
| aiff-c adpcm | 6 | 6 | 6 |  |
| ogg opus | 27 | 27 | 27 | 101 dB |
| ogg opus speech | 24 | 24 | 24 | 101 dB |
| caf opus speech | 24 | 24 | 24 | 101 dB |
| ac-3 | 24 | 24 | 24 | 24 dB, -0.2 dB to other noise |
| e-ac-3 | 24 | 24 | 24 | 23 dB, -0.2 dB to other noise |
| mp4 ac-3 | 16 | 16 | 16 | 26 dB, -0.2 dB to other noise |
| mp4 e-ac-3 | 16 | 16 | 16 | 24 dB, -0.1 dB to other noise |
| matroska ac-3 | 16 | 16 | 16 | 26 dB, -0.2 dB to other noise |
| matroska e-ac-3 | 16 | 16 | 16 | 24 dB, -0.1 dB to other noise |
| dts | 2 | not supported yet | | |
| truehd | 2 | 2 | 2 |  |
| mlp | 8 | 8 | 8 |  |
| matroska truehd | 2 | 2 | 2 |  |
| tta | 8 | not supported yet | | |
| ogg speex | 84 | 84 | 84 | 71 dB |
| flv speex | 11 | 11 | 11 | 84 dB |
| sbc | 24 | 24 | 24 | 77 dB |
| flv nellymoser | 5 | 5 | 5 | 137 dB |
| wav dfpwm | 2 | 2 | 2 |  |
| wavpack | 72 | 72 | 72 |  |
| adx | 6 | 6 | 6 |  |
| wav g.722 | 1 | 1 | 1 |  |
| flv mp3 | 2 | 2 | 2 | 114 dB |
| flv aac | 4 | 4 | 4 | 136 dB |
| flv opus | 18 | 18 | 18 | 101 dB |
| flv adpcm | 6 | 6 | 6 | inf dB |
| flv pcm | 2 | 2 | 2 |  |
| wav mp3 | 4 | 4 | 4 | 114 dB |
| wav ac-3 | 4 | 4 | 4 | 51 dB |
| wav yamaha adpcm | 4 | 4 | 4 | inf dB |
| wave64 adpcm | 8 | 8 | 8 | 54 dB |
| mpeg-ts mp2 | 4 | 4 | 4 | 48 dB |
| mpeg-ts ac-3 | 4 | 4 | 4 | 51 dB |
| mpeg-ts aac | 4 | 4 | 4 | 136 dB |
| mpeg-ts latm | 4 | 4 | 4 | 136 dB |
| mpeg-ts studio pcm | 3 | 3 | 3 |  |
| mpeg-ts opus | 10 | 10 | 10 | 101 dB |
| program stream mp2 | 4 | 4 | 4 | 48 dB |
| program stream ac-3 | 2 | 2 | 2 | 55 dB |
| program stream pcm | 2 | 2 | 2 |  |
| avi pcm | 16 | 16 | 16 |  |
| avi adpcm | 8 | 8 | 8 | 54 dB |
| avi mp3 | 4 | 4 | 4 | 114 dB |
| avi aac | 4 | 4 | 4 | 136 dB |
| avi ac-3 | 4 | 4 | 4 | 51 dB |
| mov pcm | 60 | 60 | 60 |  |
| mp4 opus | 27 | 27 | 27 | 101 dB |
| matroska aac | 18 | 18 | 18 | 136 dB |
| matroska mp3 | 4 | 4 | 4 | 114 dB |
| matroska alac | 8 | 8 | 8 |  |
| matroska wavpack | 8 | 8 | 8 |  |
