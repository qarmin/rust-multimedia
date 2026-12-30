# Damaged fields

Written by `scripts/measure_fields.py`: every byte of a sample that is not data of a picture or of sound is damaged once, by flipping the lowest bit, the highest or all of them, and the file is repaired. The shares are means over all these files: decoded pictures and packets of sound that are the same as in the undamaged file when ffmpeg reads the result. `wrong` counts files with a picture that the original does not have, `unnoticed` those called intact although something is missing in ffmpeg.

| sample | flipped | files | pictures | sound | wrong | unnoticed |
|---|---|---:|---:|---:|---:|---:|
| mp4/audio_moov_last.mp4 | 0x01 | 2185 | 99.88% | 98.91% | 0 | 29 |
| mp4/audio_moov_last.mp4 | 0x80 | 2185 | 99.95% | 99.31% | 1 | 5 |
| mp4/audio_moov_last.mp4 | 0xFF | 2185 | 99.90% | 99.12% | 0 | 4 |
| hevc/main.mp4 | 0x01 | 3437 | 99.67% |  | 0 | 13 |
| hevc/main.mp4 | 0x80 | 3437 | 99.64% |  | 0 | 11 |
| hevc/main.mp4 | 0xFF | 3437 | 99.55% |  | 0 | 15 |
| mp4/fragmented.mp4 | 0x01 | 2405 | 98.01% | 95.94% | 0 | 145 |
| mp4/fragmented.mp4 | 0x80 | 2405 | 98.07% | 96.09% | 1 | 133 |
| mp4/fragmented.mp4 | 0xFF | 2405 | 98.09% | 95.86% | 0 | 136 |
| mp4/quicktime_pcm.mov | 0x01 | 1880 | 99.86% | 96.71% | 0 | 120 |
| mp4/quicktime_pcm.mov | 0x80 | 1880 | 99.94% | 95.70% | 1 | 99 |
| mp4/quicktime_pcm.mov | 0xFF | 1880 | 99.88% | 95.59% | 0 | 97 |
| mkv/audio.mkv | 0x01 | 1220 | 100.00% | 100.00% | 0 | 0 |
| mkv/audio.mkv | 0x80 | 1220 | 100.00% | 100.00% | 0 | 0 |
| mkv/audio.mkv | 0xFF | 1220 | 100.00% | 100.00% | 0 | 0 |
| mkv/live.mkv | 0x01 | 1084 | 100.00% | 100.00% | 0 | 0 |
| mkv/live.mkv | 0x80 | 1084 | 100.00% | 100.00% | 0 | 0 |
| mkv/live.mkv | 0xFF | 1084 | 100.00% | 100.00% | 0 | 0 |
| vp9/alt_ref.webm | 0x01 | 654 | 100.00% |  | 0 | 0 |
| vp9/alt_ref.webm | 0x80 | 654 | 100.00% |  | 0 | 0 |
| vp9/alt_ref.webm | 0xFF | 654 | 99.54% |  | 0 | 0 |
| avi/audio_mp3.avi | 0x01 | 11612 | 99.36% | 99.12% | 2 | 121 |
| avi/audio_mp3.avi | 0x80 | 11612 | 99.29% | 98.91% | 4 | 116 |
| avi/audio_mp3.avi | 0xFF | 11612 | 99.29% | 98.91% | 4 | 115 |
| avi/no_b_frames.avi | 0x01 | 6071 | 100.00% |  | 0 | 0 |
| avi/no_b_frames.avi | 0x80 | 6071 | 100.00% |  | 0 | 0 |
| avi/no_b_frames.avi | 0xFF | 6071 | 99.14% |  | 3 | 11 |
| flv/audio_aac.flv | 0x01 | 1649 | 99.99% | 100.00% | 0 | 0 |
| flv/audio_aac.flv | 0x80 | 1649 | 100.00% | 100.00% | 0 | 0 |
| flv/audio_aac.flv | 0xFF | 1649 | 100.00% | 100.00% | 0 | 0 |
