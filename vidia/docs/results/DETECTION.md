# Detection of damage

Written by `uv run scripts/measure_detection.py`: seeded damage inside the video packets of the generated samples, 40 times for each sample and kind. Damage counts when ffmpeg decodes other frames than from the healthy file or reports an error. "ffmpeg" found it when `ffmpeg -v error` printed anything.

Damage without any effect: 1311 files, 538 of them reported by vidia.

| codec and damage | damaged | vidia | ffmpeg | only vidia | only ffmpeg |
|---|---|---|---|---|---|
| asf, one bit | 90 | 87.8% | 38.9% | 44 | 0 |
| asf, 8 random bytes | 99 | 98.0% | 62.6% | 35 | 0 |
| asf, 64 random bytes | 102 | 100.0% | 60.8% | 40 | 0 |
| asf, 512 zeros | 98 | 92.9% | 70.4% | 25 | 3 |
| av1, one bit | 506 | 95.3% | 75.9% | 111 | 13 |
| av1, 8 random bytes | 549 | 98.2% | 76.5% | 127 | 8 |
| av1, 64 random bytes | 542 | 99.4% | 76.9% | 124 | 2 |
| av1, 512 zeros | 532 | 94.5% | 75.9% | 128 | 29 |
| dnxhd, one bit | 116 | 46.6% | 41.4% | 7 | 1 |
| dnxhd, 8 random bytes | 114 | 84.2% | 79.8% | 9 | 4 |
| dnxhd, 64 random bytes | 114 | 97.4% | 98.2% | 2 | 3 |
| dnxhd, 512 zeros | 120 | 100.0% | 97.5% | 3 | 0 |
| dv, one bit | 166 | 25.3% | 25.3% | 4 | 4 |
| dv, 8 random bytes | 226 | 65.0% | 59.7% | 18 | 6 |
| dv, 64 random bytes | 262 | 95.4% | 93.1% | 7 | 1 |
| dv, 512 zeros | 278 | 100.0% | 79.9% | 56 | 0 |
| ffv1, one bit | 240 | 96.7% | 66.7% | 72 | 0 |
| ffv1, 8 random bytes | 240 | 97.5% | 66.7% | 74 | 0 |
| ffv1, 64 random bytes | 240 | 97.5% | 66.7% | 74 | 0 |
| ffv1, 512 zeros | 240 | 92.5% | 66.7% | 62 | 0 |
| flv, one bit | 81 | 97.5% | 30.9% | 54 | 0 |
| flv, 8 random bytes | 82 | 100.0% | 24.4% | 62 | 0 |
| flv, 64 random bytes | 81 | 100.0% | 23.5% | 62 | 0 |
| flv, 512 zeros | 85 | 100.0% | 25.9% | 63 | 0 |
| h263, one bit | 320 | 58.1% | 46.2% | 39 | 1 |
| h263, 8 random bytes | 320 | 96.6% | 81.9% | 50 | 3 |
| h263, 64 random bytes | 320 | 100.0% | 93.8% | 20 | 0 |
| h263, 512 zeros | 320 | 100.0% | 97.2% | 9 | 0 |
| h264, one bit | 1047 | 88.3% | 57.2% | 346 | 21 |
| h264, 8 random bytes | 1048 | 99.5% | 63.1% | 382 | 0 |
| h264, 64 random bytes | 1058 | 99.5% | 64.3% | 373 | 0 |
| h264, 512 zeros | 1072 | 100.0% | 79.6% | 219 | 0 |
| hevc, one bit | 739 | 98.9% | 4.3% | 699 | 0 |
| hevc, 8 random bytes | 743 | 99.9% | 4.7% | 707 | 0 |
| hevc, 64 random bytes | 744 | 99.9% | 5.1% | 705 | 0 |
| hevc, 512 zeros | 751 | 100.0% | 6.7% | 701 | 0 |
| mjpeg, one bit | 152 | 63.8% | 25.7% | 58 | 0 |
| mjpeg, 8 random bytes | 158 | 72.8% | 46.2% | 42 | 0 |
| mjpeg, 64 random bytes | 159 | 86.2% | 69.8% | 26 | 0 |
| mjpeg, 512 zeros | 160 | 99.4% | 95.6% | 6 | 0 |
| mpeg1, one bit | 79 | 84.8% | 51.9% | 26 | 0 |
| mpeg1, 8 random bytes | 80 | 100.0% | 97.5% | 2 | 0 |
| mpeg1, 64 random bytes | 80 | 100.0% | 100.0% | 0 | 0 |
| mpeg1, 512 zeros | 80 | 100.0% | 100.0% | 0 | 0 |
| mpeg2, one bit | 305 | 83.3% | 60.3% | 70 | 0 |
| mpeg2, 8 random bytes | 314 | 99.7% | 98.1% | 5 | 0 |
| mpeg2, 64 random bytes | 316 | 100.0% | 98.4% | 5 | 0 |
| mpeg2, 512 zeros | 314 | 100.0% | 98.4% | 5 | 0 |
| mpeg4, one bit | 455 | 67.3% | 51.9% | 81 | 11 |
| mpeg4, 8 random bytes | 466 | 94.6% | 80.3% | 81 | 14 |
| mpeg4, 64 random bytes | 468 | 97.4% | 94.0% | 27 | 11 |
| mpeg4, 512 zeros | 469 | 97.9% | 100.0% | 0 | 10 |
| mpegps, one bit | 75 | 73.3% | 52.0% | 16 | 0 |
| mpegps, 8 random bytes | 89 | 95.5% | 83.1% | 14 | 3 |
| mpegps, 64 random bytes | 90 | 100.0% | 82.2% | 16 | 0 |
| mpegps, 512 zeros | 89 | 96.6% | 77.5% | 20 | 3 |
| mpegts, one bit | 150 | 78.0% | 37.3% | 61 | 0 |
| mpegts, 8 random bytes | 152 | 96.7% | 57.2% | 60 | 0 |
| mpegts, 64 random bytes | 156 | 98.7% | 66.0% | 51 | 0 |
| mpegts, 512 zeros | 160 | 100.0% | 70.6% | 47 | 0 |
| msmpeg4, one bit | 279 | 71.3% | 29.7% | 116 | 0 |
| msmpeg4, 8 random bytes | 280 | 97.9% | 42.5% | 157 | 2 |
| msmpeg4, 64 random bytes | 280 | 99.6% | 44.3% | 155 | 0 |
| msmpeg4, 512 zeros | 280 | 99.6% | 72.9% | 76 | 1 |
| ogg, one bit | 160 | 100.0% | 90.0% | 16 | 0 |
| ogg, 8 random bytes | 160 | 100.0% | 98.1% | 3 | 0 |
| ogg, 64 random bytes | 160 | 100.0% | 96.9% | 5 | 0 |
| ogg, 512 zeros | 160 | 100.0% | 95.6% | 7 | 0 |
| prores, one bit | 151 | 26.5% | 16.6% | 15 | 0 |
| prores, 8 random bytes | 159 | 61.0% | 50.3% | 19 | 2 |
| prores, 64 random bytes | 160 | 96.2% | 61.9% | 55 | 0 |
| prores, 512 zeros | 160 | 100.0% | 8.1% | 147 | 0 |
| vp8, one bit | 319 | 89.3% | 0.3% | 284 | 0 |
| vp8, 8 random bytes | 320 | 81.6% | 1.6% | 256 | 0 |
| vp8, 64 random bytes | 320 | 86.2% | 0.6% | 274 | 0 |
| vp8, 512 zeros | 320 | 98.4% | 3.8% | 303 | 0 |
| vp9, one bit | 440 | 99.5% | 1.1% | 433 | 0 |
| vp9, 8 random bytes | 440 | 100.0% | 0.9% | 436 | 0 |
| vp9, 64 random bytes | 440 | 99.8% | 2.3% | 429 | 0 |
| vp9, 512 zeros | 440 | 95.7% | 4.3% | 402 | 0 |

| sample | damaged | vidia | ffmpeg | only vidia | only ffmpeg |
|---|---|---|---|---|---|
| asf/h264 | 145 | 96.6% | 56.6% | 59 | 1 |
| asf/mpeg4 | 87 | 83.9% | 82.8% | 3 | 2 |
| asf/open_gops | 157 | 99.4% | 47.1% | 82 | 0 |
| av1/aom | 160 | 91.2% | 63.8% | 55 | 11 |
| av1/aom_10bit | 159 | 91.8% | 81.1% | 30 | 13 |
| av1/aom_422_12bit | 140 | 100.0% | 100.0% | 0 | 0 |
| av1/aom_444 | 138 | 100.0% | 85.5% | 20 | 0 |
| av1/aom_alt_ref | 127 | 100.0% | 91.3% | 11 | 0 |
| av1/aom_grain | 110 | 100.0% | 78.2% | 24 | 0 |
| av1/aom_gray | 139 | 100.0% | 92.8% | 10 | 0 |
| av1/aom_lossless | 160 | 100.0% | 6.2% | 150 | 0 |
| av1/aom_odd_size | 155 | 91.0% | 93.5% | 7 | 11 |
| av1/aom_screen | 150 | 98.7% | 83.3% | 25 | 2 |
| av1/aom_tiles | 144 | 97.9% | 88.2% | 17 | 3 |
| av1/rav1e | 158 | 97.5% | 65.8% | 53 | 3 |
| av1/svt | 156 | 93.6% | 80.8% | 29 | 9 |
| av1/svt_10bit | 120 | 95.0% | 72.5% | 27 | 0 |
| av1/svt_superres | 113 | 100.0% | 71.7% | 32 | 0 |
| dnxhd/444 | 158 | 74.7% | 75.9% | 6 | 8 |
| dnxhd/hqx_10bit | 156 | 86.5% | 84.6% | 3 | 0 |
| dnxhd/lb | 150 | 85.3% | 77.3% | 12 | 0 |
| dv/dvcpro | 142 | 75.4% | 57.0% | 26 | 0 |
| dv/dvcpro50 | 118 | 77.1% | 81.4% | 1 | 6 |
| dv/high_1080_50 | 135 | 74.1% | 64.4% | 14 | 1 |
| dv/high_1080_60 | 126 | 81.0% | 76.2% | 6 | 0 |
| dv/high_720 | 141 | 72.3% | 62.4% | 15 | 1 |
| dv/home_50 | 146 | 74.7% | 61.6% | 20 | 1 |
| dv/home_60 | 124 | 85.5% | 84.7% | 3 | 2 |
| ffv1/golomb | 160 | 100.0% | 100.0% | 0 | 0 |
| ffv1/gray_16bit | 160 | 100.0% | 100.0% | 0 | 0 |
| ffv1/range_10bit | 160 | 100.0% | 100.0% | 0 | 0 |
| ffv1/rgb_12bit | 160 | 100.0% | 100.0% | 0 | 0 |
| ffv1/version0 | 160 | 100.0% | 0.0% | 160 | 0 |
| ffv1/version1 | 160 | 76.2% | 0.0% | 122 | 0 |
| flv/audio_aac | 11 | 100.0% | 100.0% | 0 | 0 |
| flv/audio_mp3 | 158 | 100.0% | 43.7% | 89 | 0 |
| flv/hevc | 160 | 98.8% | 3.8% | 152 | 0 |
| h263/four_vectors | 160 | 86.9% | 85.6% | 2 | 0 |
| h263/groups | 160 | 84.4% | 73.8% | 17 | 0 |
| h263/phone | 160 | 88.1% | 85.6% | 5 | 1 |
| h263/sorenson | 160 | 90.6% | 90.0% | 3 | 2 |
| h263/sorenson_odd_size | 160 | 100.0% | 90.0% | 16 | 0 |
| h263/sub_qcif | 160 | 86.9% | 81.2% | 10 | 1 |
| h263/version_2 | 160 | 88.1% | 71.9% | 26 | 0 |
| h263/version_2_tools | 160 | 84.4% | 60.0% | 39 | 0 |
| h264/avc3_in_band | 159 | 99.4% | 50.9% | 77 | 0 |
| h264/baseline_cavlc | 157 | 91.1% | 81.5% | 15 | 0 |
| h264/cropped | 157 | 100.0% | 59.2% | 64 | 0 |
| h264/gray | 151 | 99.3% | 58.3% | 62 | 0 |
| h264/high10 | 159 | 100.0% | 54.1% | 73 | 0 |
| h264/high422 | 154 | 100.0% | 55.8% | 68 | 0 |
| h264/high422_cavlc_10bit | 159 | 89.9% | 74.2% | 25 | 0 |
| h264/high444_cabac | 159 | 100.0% | 50.9% | 78 | 0 |
| h264/high444_cavlc_interlaced_10bit | 155 | 94.2% | 85.8% | 13 | 0 |
| h264/high444_lossless | 160 | 100.0% | 57.5% | 68 | 0 |
| h264/high_8x8dct_cabac | 159 | 100.0% | 56.0% | 70 | 0 |
| h264/high_8x8dct_cavlc | 157 | 95.5% | 68.8% | 42 | 0 |
| h264/interlaced_cabac | 155 | 100.0% | 60.6% | 61 | 0 |
| h264/interlaced_cavlc | 158 | 95.6% | 83.5% | 19 | 0 |
| h264/interlaced_constrained | 160 | 88.1% | 100.0% | 0 | 19 |
| h264/lossless | 158 | 99.4% | 50.0% | 78 | 0 |
| h264/lossless_cavlc_422 | 160 | 84.4% | 79.4% | 8 | 0 |
| h264/main_cabac_b | 159 | 100.0% | 54.7% | 72 | 0 |
| h264/main_cavlc_b_temporal | 157 | 88.5% | 74.5% | 22 | 0 |
| h264/no_deblock_low_qp | 159 | 100.0% | 69.2% | 49 | 0 |
| h264/one_macroblock | 134 | 98.5% | 73.1% | 36 | 2 |
| h264/open_gop | 158 | 100.0% | 52.5% | 75 | 0 |
| h264/scaling_matrix | 158 | 100.0% | 60.1% | 63 | 0 |
| h264/slices_cabac | 155 | 100.0% | 74.8% | 39 | 0 |
| h264/slices_cavlc | 159 | 91.8% | 81.1% | 17 | 0 |
| h264/weighted_fade | 149 | 100.0% | 59.7% | 60 | 0 |
| h264/zerolatency_refresh | 160 | 100.0% | 58.8% | 66 | 0 |
| hevc/chroma_offset | 144 | 98.6% | 42.4% | 81 | 0 |
| hevc/closed_gop | 158 | 100.0% | 3.8% | 152 | 0 |
| hevc/cropped | 160 | 100.0% | 1.9% | 157 | 0 |
| hevc/gray | 160 | 98.8% | 2.5% | 154 | 0 |
| hevc/in_band | 142 | 100.0% | 4.2% | 136 | 0 |
| hevc/leading | 139 | 100.0% | 2.9% | 135 | 0 |
| hevc/lossless | 160 | 98.8% | 0.0% | 158 | 0 |
| hevc/low_qp_no_filters | 160 | 99.4% | 0.0% | 159 | 0 |
| hevc/main | 159 | 99.4% | 3.1% | 153 | 0 |
| hevc/main10 | 159 | 100.0% | 1.3% | 157 | 0 |
| hevc/main12 | 160 | 100.0% | 1.9% | 157 | 0 |
| hevc/open_gop | 160 | 99.4% | 1.2% | 157 | 0 |
| hevc/slices | 160 | 100.0% | 16.2% | 134 | 0 |
| hevc/tools | 159 | 99.4% | 0.6% | 157 | 0 |
| hevc/wavefront | 160 | 100.0% | 3.8% | 154 | 0 |
| hevc/weighted_fade | 158 | 100.0% | 8.2% | 145 | 0 |
| hevc/yuv422 | 160 | 100.0% | 2.5% | 156 | 0 |
| hevc/yuv422_10 | 159 | 100.0% | 1.3% | 157 | 0 |
| hevc/yuv444 | 160 | 100.0% | 4.4% | 153 | 0 |
| mjpeg/odd_size | 156 | 100.0% | 59.6% | 63 | 0 |
| mjpeg/yuv420 | 156 | 61.5% | 57.7% | 6 | 0 |
| mjpeg/yuv422 | 158 | 61.4% | 58.2% | 5 | 0 |
| mjpeg/yuv444 | 159 | 100.0% | 63.5% | 58 | 0 |
| mpeg1/bidirectional | 159 | 100.0% | 82.4% | 28 | 0 |
| mpeg1/low_quantizer | 160 | 92.5% | 92.5% | 0 | 0 |
| mpeg2/bidirectional | 160 | 85.6% | 85.6% | 0 | 0 |
| mpeg2/closed_groups | 160 | 90.0% | 90.0% | 0 | 0 |
| mpeg2/interlaced | 156 | 100.0% | 89.7% | 16 | 0 |
| mpeg2/leading | 137 | 100.0% | 86.1% | 19 | 0 |
| mpeg2/odd_size | 160 | 100.0% | 86.9% | 21 | 0 |
| mpeg2/other_codes | 159 | 100.0% | 93.7% | 10 | 0 |
| mpeg2/simple | 160 | 100.0% | 88.1% | 19 | 0 |
| mpeg2/yuv422 | 157 | 91.7% | 91.7% | 0 | 0 |
| mpeg4/four_vectors | 159 | 87.4% | 78.0% | 16 | 1 |
| mpeg4/interlaced | 160 | 85.6% | 76.9% | 16 | 2 |
| mpeg4/interlaced_quarter_samples | 160 | 83.8% | 73.1% | 19 | 2 |
| mpeg4/packed | 107 | 86.0% | 92.5% | 0 | 7 |
| mpeg4/partitioned | 160 | 85.6% | 83.1% | 7 | 3 |
| mpeg4/quarter_samples | 160 | 100.0% | 85.0% | 24 | 0 |
| mpeg4/simple | 160 | 93.1% | 82.5% | 17 | 0 |
| mpeg4/smallest | 152 | 76.3% | 88.2% | 10 | 28 |
| mpeg4/video_packets | 160 | 85.0% | 73.8% | 21 | 3 |
| mpeg4/weighted | 160 | 88.8% | 73.8% | 24 | 0 |
| mpeg4/xvid_b | 160 | 100.0% | 91.2% | 14 | 0 |
| mpeg4/xvid_global_motion | 160 | 100.0% | 86.9% | 21 | 0 |
| mpegps/ac3 | 25 | 88.0% | 100.0% | 0 | 3 |
| mpegps/h264 | 153 | 99.3% | 56.2% | 66 | 0 |
| mpegps/mpeg1 | 160 | 87.5% | 87.5% | 0 | 0 |
| mpegps/mpeg2 | 5 | 40.0% | 100.0% | 0 | 3 |
| mpegts/h264_open_gop | 149 | 98.7% | 58.4% | 60 | 0 |
| mpegts/hevc | 151 | 99.3% | 4.6% | 143 | 0 |
| mpegts/mpeg2 | 159 | 87.4% | 86.2% | 2 | 0 |
| mpegts/mpeg4 | 159 | 89.3% | 80.5% | 14 | 0 |
| msmpeg4/coarse | 160 | 100.0% | 64.4% | 57 | 0 |
| msmpeg4/low_rate | 159 | 89.9% | 61.0% | 48 | 2 |
| msmpeg4/v2 | 160 | 90.6% | 78.8% | 19 | 0 |
| msmpeg4/v3 | 160 | 92.5% | 51.2% | 66 | 0 |
| msmpeg4/wmv1 | 160 | 92.5% | 43.8% | 78 | 0 |
| msmpeg4/wmv2 | 160 | 90.0% | 21.2% | 111 | 1 |
| msmpeg4/wmv2_tools | 160 | 89.4% | 11.2% | 125 | 0 |
| ogg/theora | 160 | 100.0% | 99.4% | 1 | 0 |
| ogg/theora_422 | 160 | 100.0% | 98.8% | 2 | 0 |
| ogg/theora_444 | 160 | 100.0% | 83.1% | 27 | 0 |
| ogg/vp8 | 160 | 100.0% | 99.4% | 1 | 0 |
| prores/alpha_4444 | 160 | 78.8% | 52.5% | 42 | 0 |
| prores/fields_garbage_below | 154 | 74.0% | 33.8% | 62 | 0 |
| prores/interlaced | 158 | 63.3% | 31.0% | 51 | 0 |
| prores/proxy | 158 | 70.3% | 20.3% | 81 | 2 |
| vp8/alt_ref | 160 | 89.4% | 0.6% | 142 | 0 |
| vp8/bilinear | 160 | 86.9% | 0.0% | 139 | 0 |
| vp8/good | 160 | 83.8% | 0.0% | 134 | 0 |
| vp8/odd_size | 160 | 87.5% | 0.6% | 139 | 0 |
| vp8/partitions | 160 | 100.0% | 8.1% | 147 | 0 |
| vp8/realtime | 159 | 84.3% | 1.9% | 131 | 0 |
| vp8/simple_filter | 160 | 88.1% | 0.6% | 140 | 0 |
| vp8/whole_vectors | 160 | 91.2% | 0.6% | 145 | 0 |
| vp9/alt_ref | 160 | 99.4% | 1.2% | 157 | 0 |
| vp9/lossless | 160 | 100.0% | 0.0% | 160 | 0 |
| vp9/odd_size | 160 | 88.1% | 0.6% | 140 | 0 |
| vp9/profile0 | 160 | 100.0% | 0.6% | 159 | 0 |
| vp9/profile1_440 | 160 | 100.0% | 0.6% | 159 | 0 |
| vp9/profile1_444 | 160 | 100.0% | 0.0% | 160 | 0 |
| vp9/profile2_10bit | 160 | 99.4% | 1.9% | 156 | 0 |
| vp9/profile3_12bit_422 | 160 | 100.0% | 0.6% | 159 | 0 |
| vp9/realtime | 160 | 100.0% | 3.8% | 154 | 0 |
| vp9/resilient | 160 | 100.0% | 1.9% | 157 | 0 |
| vp9/tiles | 160 | 99.4% | 12.5% | 139 | 0 |
