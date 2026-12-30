# Recovery of damaged files

Written by `uv run scripts/measure_recovery.py`: the generated samples with damage at fixed places. Each cell is the share of the pictures of the sample that the repaired file shows, compared bit by bit after decoding with ffmpeg. `-` means that nothing was recovered, `intact` that the damage has no effect that `check` can see, "wrong" counts pictures that differ from all of the original, and `!` marks files that `check` still calls damaged. The sample itself is the `--reference`, which only files without any description of their video need. The damaged block is 4096 bytes long, or a tenth of the file.

| sample | cut 80% | cut 50% | cut 20% | zeros | noise | missing block | header | three bits |
|---|---|---|---|---|---|---|---|---|
| mp4/audio_ac3.mp4 | 80% | 48% | 16% | 68% | 48% | 60% | 100% | 40% |
| mp4/audio_faststart.mp4 | 80% | 40% | 8% | 60% | 80% | 56% | 100% | 80% |
| mp4/audio_moov_last.mp4 | 80% | 48% | 16% | 68% | 48% | 60% | 100% | 36% |
| mp4/dash.mp4 | 80% | 44% | 12% | 64% | 48% | 36% | 100% | 80% |
| mp4/delayed_start.mp4 | 71% | 50% | 7% | 79% | 43% | 57% | 100% | 36% |
| mp4/fragmented.mp4 | 80% | 40% | 12% | 60% | 88% | 60% | 100% | 88% |
| mp4/fragmented_old_base.mp4 | 80% | 40% | 8% | 60% | 84% | 56% | 100% | 44% |
| mp4/negative_cts.mp4 | 71% | 50% | 7% | 79% | 43% | 57% | 100% | 14% |
| mp4/quicktime_pcm.mov | 88% | 56% | 28% | 76% | 96% | 64% | 100% | 80% |
| mp4/rotated.mp4 | 71% | 50% | 7% | 79% | 43% | 57% | 100% | 50% |
| mp4/variable_rate.mp4 | 75% | 50% | 10% | 50% | 70% | 35% | 100% | 25% |
| mkv/audio.mkv | 80% | 44% | 12% | 64% | 48% | 60% | 100% | 80% |
| mkv/audio_aac_5_1.mkv | 80% | 48% | 16% | 68% | 48% | 60% | 100% | 80% |
| mkv/audio_eac3.mkv | 80% | 44% | 12% | 64% | 48% | 60% | 100% | 100% |
| mkv/audio_flac.mkv | 80% | 44% | 16% | 64% | 48% | 60% | 100% | 100% |
| mkv/audio_mp3.mkv | 80% | 44% | 12% | 64% | 48% | 60% | 100% | 64% |
| mkv/audio_opus.mkv | 80% | 44% | 16% | 64% | 48% | 60% | 100% | 84% |
| mkv/clusters.mkv | 70% | 43% | 13% | 77% | 57% | 67% | 100% | 67% |
| mkv/live.mkv | 80% | 44% | 12% | 64% | 48% | 60% | 100% | 96% |
| avi/audio_mp3.avi | 76% | 36% | - | 56% | 64% | 80% | 100% | 40% |
| avi/audio_pcm.avi | 84% | 52% | 20% | 72% | 88% | 60% | 100% | 72% |
| avi/no_b_frames.avi | 71% | 29% | - | 57% | 64% | 43% | 100% | 64% |
| avi/open_gops.avi | 73% | 37% | - | 57% | 57% | 20% | 100% | 63% |
| flv/audio_aac.flv | 76% | 44% | 16% | 64% (4 wrong) | 84% | 76% | 100% | 60% |
| flv/audio_mp3.flv | 80% | 44% | intact | 64% | 48% | 60% | 100% | 92% |
| flv/hevc.flv | 64% | 29% | - | 29% | 50% | 57% | 100% | 43% |
| ogg/theora.mov | - | - | - | - | 64% (1 wrong)! | 86% | 100% | 71% |
| ogg/theora.ogv | 80% | 44% | 4% | 64% | 64% | 24% | - | 64% |
| ogg/theora_422.ogv | 86% | 7% | - | 21% | - | 7% | - | 21% |
| ogg/theora_444.mkv | 79% | 50% | 7% | 64% | 36% | 50% | 100% | 50% |
| ogg/vp8.ogg | 80% | 40% | - | 40% | 64% | 24% | - | 64% |
| asf/h264.wmv | 68% | 40% | 12% | 52% | 64% | 32% | 100% | 48% |
| asf/mpeg4.asf | 80% | 44% | 16% | 84% | 68% (6 wrong) | 36% | 100% | 44% (8 wrong) |
| asf/open_gops.asf | 73% | 43% | 13% | 63% | 23% | 37% | 100% | 90% (1 wrong) |
| h264/avc3_in_band.mp4 | 86% | 43% | 7% | 57% | 36% | 57% | 100% | 29% |
| h264/baseline_cavlc.mp4 | 71% | 50% | 7% | 50% | 64% | 79% | 100% | 29% |
| h264/cropped.mp4 | 79% | 43% | 7% | 43% | 14% | 29% | 100% | 86% |
| h264/gray.mp4 | 79% | 43% | - | 43% | 14% | 29% | 100% | 43% |
| h264/high10.mp4 | 71% | 36% | 7% | 36% | 14% | 29% | 100% | 7% |
| h264/high422.mp4 | 71% | 36% | 7% | 36% | 14% | 29% | 100% | 57% |
| h264/high422_cavlc_10bit.mp4 | 71% | 36% | 7% | 36% | 14% | 29% | 100% | 29% (3 wrong) |
| h264/high444_cabac.mp4 | 71% | 50% | 7% | 50% | 29% | 36% | 100% | 50% |
| h264/high444_cavlc_interlaced_10bit.mp4 | 79% | 43% | 7% | 43% | 14% | 29% | 100% | 14% |
| h264/high444_lossless.mp4 | 67% | 33% | 17% | 33% | 67% | 83% | 100% | 17% |
| h264/high_8x8dct_cabac.mp4 | 71% | 43% | 7% | 43% | 21% | 29% | 100% | 7% |
| h264/high_8x8dct_cavlc.mp4 | 71% | 36% | 7% | 36% | 21% | 29% | 100% | 29% |
| h264/interlaced_cabac.mp4 | 71% | 36% | 7% | 36% | 14% | 29% | 100% | 7% |
| h264/interlaced_cavlc.mp4 | 71% | 36% | 7% | 36% | 14% | 29% | 100% | 71% (1 wrong) |
| h264/interlaced_constrained.mp4 | 75% | 38% | 12% | 38% | 25% | 25% | 100% | 12% |
| h264/lossless.mp4 | 75% | 38% | 12% | 38% | 25% | 38% | 100% | 25% |
| h264/lossless_cavlc_422.mp4 | 67% | 50% | 17% | 50% | 67% | 83% | 100% | 50% |
| h264/main_cabac_b.mp4 | 79% | 36% | 7% | 36% | 14% | 29% | 100% | 7% |
| h264/main_cavlc_b_temporal.mp4 | 71% | 36% | 7% | 36% | 14% | 29% | 100% | 29% |
| h264/no_deblock_low_qp.mp4 | 67% | 33% | - | 33% | 17% | 17% | 100% | - |
| h264/one_macroblock.mp4 | 100% | 64% | - | 64% | - | 14% | 100% | - |
| h264/open_gop.mp4 | 75% | 46% | 12% | 46% | 54% | 62% | 100% | 88% |
| h264/scaling_matrix.mp4 | 79% | 36% | 7% | 36% | 14% | 29% | 100% | 7% |
| h264/slices_cabac.mp4 | 79% | 36% | 7% | 36% | 14% | 21% | 100% | 7% |
| h264/slices_cavlc.mp4 | 71% | 36% | - | 36% | 7% | 21% | 100% | intact |
| h264/weighted_fade.mp4 | 86% | 57% | 21% | 57% | 36% | 43% | 100% | 64% |
| h264/zerolatency_refresh.mp4 | 79% | 50% | 14% | 50% | 29% | 43% | 100% | 43% |
| hevc/chroma_offset.mp4 | 100% | 100% | 100% | intact | intact | 100% | 100% | intact |
| hevc/closed_gop.mkv | 71% | 38% | 4% | 71% | 50% | 67% | 100% | 67% |
| hevc/cropped.mp4 | 100% | 57% | 14% | 57% | 29% | 43% | 100% | 57% |
| hevc/gray.mp4 | 100% | 75% | 12% | 75% | 25% | 50% | 100% | 25% |
| hevc/in_band.mp4 | 71% | 43% | 7% | 57% | 36% | 36% | 100% | 57% |
| hevc/leading.ts | 60% | 20% | - | 20% | - | 80% | 100% | 70% |
| hevc/lossless.mp4 | 83% | 50% | 17% | 83% | 17% | 33% | 100% | 33% |
| hevc/low_qp_no_filters.mp4 | 83% | 33% | 17% | 33% | 17% | 33% | 100% | 17% |
| hevc/main.mp4 | 93% | 43% | 7% | 43% | 21% | 36% | 100% | 71% |
| hevc/main10.mp4 | 93% | 43% | 7% | 43% | 21% | 36% | 100% | 29% |
| hevc/main12.mp4 | 100% | 50% | 12% | 50% | 12% | 38% | 100% | 12% |
| hevc/open_gop.mp4 | 83% | 50% | 17% | 50% | 54% | 71% | 100% | 42% |
| hevc/slices.mp4 | 79% | 50% | 7% | 50% | 29% | 29% | 100% | 50% |
| hevc/tools.mp4 | 86% | 43% | 7% | 43% | 29% | 43% | 100% | 71% |
| hevc/wavefront.mp4 | 86% | 43% | 7% | 43% | 21% | 36% | 100% | 43% |
| hevc/weighted_fade.mp4 | 100% | 79% | 36% | 79% | 50% | 64% | 100% | 50% |
| hevc/yuv422.mp4 | 100% | 50% | 12% | 50% | 12% | 25% | 100% | 50% |
| hevc/yuv422_10.mp4 | 100% | 50% | 12% | 50% | 12% | 25% | 100% | 25% |
| hevc/yuv444.mp4 | 100% | 50% | 12% | 50% | 12% | 38% | 100% | 100% |
| vp8/alt_ref.webm | 73% | 40% | 3% | 40% (1 wrong) | 17% | 27% | 100% | 23% |
| vp8/bilinear.webm | 58% | 25% | - | 25% (1 wrong) | - | 8% | 100% | - |
| vp8/good.webm | 83% | 42% | - | 58% (1 wrong) | 38% (1 wrong) | 58% | 100% | 46% |
| vp8/odd_size.webm | 71% | 36% | - | 36% (1 wrong) | 7% | 21% | 100% | 21% |
| vp8/partitions.mkv | 67% | 25% | - | 25% | - | 8% | 100% | 8% |
| vp8/realtime.ivf | 71% | 46% | - | 46% (1 wrong) | 58% | 79% | 100% | 79% |
| vp8/simple_filter.webm | 58% | 17% | - | 17% (1 wrong) | - | 8% | 100% | 25% |
| vp8/whole_vectors.ivf | 67% | 25% | - | 25% (1 wrong) | - | 8% | 100% | 50% |
| vp9/alt_ref.webm | 73% | 43% | 13% | 43% (1 wrong) | 27% | 33% | 100% | 33% |
| vp9/lossless.webm | 67% | 33% | 17% | 33% (1 wrong) | 17% | 33% | 100% | 17% |
| vp9/odd_size.mp4 | - | - | - | 50% (1 wrong) | 21% | 36% | 100% | 7% |
| vp9/profile0.webm | 79% | 42% | 17% | 58% (1 wrong) | 88% | 54% | 100% | 46% |
| vp9/profile1_440.webm | 62% | 25% | - | 25% (1 wrong) | - | 12% | 100% | - |
| vp9/profile1_444.webm | 62% | 25% | - | 25% (1 wrong) | - | 12% | 100% | 38% |
| vp9/profile2_10bit.webm | 62% | 25% | - | 25% (1 wrong) | - | 12% | 100% | 12% |
| vp9/profile3_12bit_422.webm | 62% | 25% | - | 25% (1 wrong) | 12% | 12% | 100% | 12% |
| vp9/realtime.ivf | 71% | 46% | 12% | 46% (1 wrong) | 75% | 88% | 100% | 62% |
| vp9/resilient.webm | 71% | 43% | 7% | 43% (1 wrong) | 21% | 29% | 100% | 7% |
| vp9/tiles.webm | 75% | 25% | - | 25% (1 wrong) | - | 12% | 100% | 75% |
| av1/aom.mp4 | - | - | - | 62% | 38% | 58% | 100% | 62% |
| av1/aom_10bit.mp4 | - | - | - | 12% | 12% | 12% | 100% | 12% |
| av1/aom_422_12bit.mkv | 17% | 17% | - | 17% | - | - | 100% | 17% |
| av1/aom_444.mkv | 17% | 17% | - | 17% | - | 17% | 100% | 17% |
| av1/aom_alt_ref.mkv | 63% | 30% | 3% | 30% | 10% | 30% | 100% | 30% |
| av1/aom_grain.mkv | 50% | 12% | - | 12% | 12% | 12% | 100% | 12% |
| av1/aom_gray.mkv | 17% | - | - | - | - | - | 100% | - |
| av1/aom_lossless.mkv | 75% | 25% | - | 25% | 25% | 25% | 100% | 50% |
| av1/aom_odd_size.mp4 | - | - | - | 36% | 7% | 7% | 100% | 7% |
| av1/aom_screen.ivf | 62% | 12% | 12% | 12% | 12% | 12% | 100% | 12% |
| av1/aom_tiles.webm | 17% | 17% | - | 17% | - | 17% | 100% | - |
| av1/rav1e.mp4 | - | - | - | 50% | 58% | 42% | 100% | 58% |
| av1/svt.mp4 | - | - | - | 63% | 50% | 60% | 100% | 43% |
| av1/svt_10bit.webm | 50% | 10% | - | 10% | 10% | 10% | 100% | 10% |
| av1/svt_superres.mkv | 50% | 10% | - | 10% | - | 10% | 100% | - |
| mjpeg/odd_size.mkv | 75% | 50% | 12% | 88% | 75% | 62% | 100% | 88% (1 wrong) |
| mjpeg/yuv420.avi | 75% | 38% | - | 75% | 75% | 75% | 100% | 62% (2 wrong) |
| mjpeg/yuv422.mov | 75% | 50% | - | 88% | 75% | 88% | 100% | 75% |
| mjpeg/yuv444.mkv | 75% | 50% | 12% | 88% | 75% | 75% | 100% | 100% |
| mpeg4/four_vectors.mp4 | - | - | - | 50% | 57% | 29% | 100% | 64% |
| mpeg4/interlaced.mp4 | - | - | - | 50% | 57% | 29% | 100% | 64% |
| mpeg4/interlaced_quarter_samples.avi | 71% | 43% | - | 86% | 50% | 64% | 100% | 43% (1 wrong) |
| mpeg4/packed.avi | 58% | 33% | - | 67% (1 wrong) | 42% (1 wrong) | 42% (1 wrong) | 100% | 42% (1 wrong) |
| mpeg4/partitioned.mp4 | - | - | - | 57% | 36% | 50% | 100% | 43% |
| mpeg4/quarter_samples.mkv | 71% | 43% | 7% | 43% | 57% (2 wrong) | 29% | 100% | 57% |
| mpeg4/simple.avi | 71% | 43% | - | 86% | 50% | 64% | 100% | 64% |
| mpeg4/smallest.mp4 | - | - | - | - | 100% | - | 100% | 100% |
| mpeg4/video_packets.mp4 | - | - | - | 50% | 64% | 36% | 100% | 43% |
| mpeg4/weighted.mov | - | - | - | 50% | 71% | 79% | 100% | 29% (4 wrong) |
| mpeg4/xvid_b.mkv | 75% | 42% | 8% | 42% | 50% (1 wrong) | 33% | 100% | 67% |
| mpeg4/xvid_global_motion.mkv | 69% | 46% | 8% | 46% | 62% | 38% | 100% | 46% |
| h263/four_vectors.mov | - | - | - | 50% | 71% | 79% | 100% | 71% (3 wrong) |
| h263/groups.mov | - | - | - | 56% | 22% | 44% | 100% | 33% (1 wrong) |
| h263/sorenson.flv | 71% | 50% | 7% | 50% (5 wrong) | 64% (2 wrong) | 79% | - | 50% |
| h263/sorenson_odd_size.mkv | 71% | 50% | 14% | 93% | 71% | 79% | 100% | 71% |
| h263/sub_qcif.mov | - | - | - | 50% | 71% | 86% | 100% | 21% (5 wrong) |
| h263/version_2.mov | - | - | - | 50% | 64% | 79% | 100% | 29% (1 wrong) |
| h263/version_2_tools.mov | - | - | - | 50% | 64% | 79% | 100% | intact |
| msmpeg4/coarse.mkv | 71% | 50% | 7% | 50% | 64% | 71% (1 wrong) | 100% | 64% |
| msmpeg4/low_rate.wmv | 43% | 21% | - | 64% (4 wrong) | 50% | 14% | 100% | 57% |
| msmpeg4/v2.avi | 71% | 43% | - | 86% | 57% | 71% | 100% | 57% |
| msmpeg4/v3.avi | 71% | 43% | 7% | 86% | 57% | 71% | 100% | 79% |
| msmpeg4/v3.mov | - | - | - | 57% | 64% | 43% | 100% | 57% |
| msmpeg4/wmv1.wmv | 71% | 50% | 7% | 50% | 71% | 36% | 100% | 57% |
| msmpeg4/wmv2.wmv | 71% | 43% | 14% | 50% (5 wrong) | 71% (2 wrong) | 36% | 100% | 43% |
| msmpeg4/wmv2_tools.avi | 86% | 43% | - | 57% | 57% | 43% | 100% | 36% (1 wrong) |
| mpeg2/bidirectional.mp4 | - | - | - | 75% | 55% | 60% | 100% | intact |
| mpeg2/closed_groups.avi | 75% | 40% | 10% | 70% | 85% | 65% | 100% | 60% (2 wrong) |
| mpeg2/interlaced.mkv | 79% | 50% | 14% | 50% | 64% | 36% | 100% | 86% (1 wrong) |
| mpeg2/leading.mkv | 64% | 27% | - | 45% (2 wrong) | 18% | 27% | 100% | 9% (2 wrong) |
| mpeg2/odd_size.mkv | 71% | 43% | 14% | 43% | 64% | 36% | 100% | 86% |
| mpeg2/other_codes.mkv | 79% | 50% | 14% | 50% | 93% | 79% | 100% | 64% |
| mpeg2/simple.mkv | 79% | 50% | 14% | 50% | 71% | 79% | 100% | 93% |
| mpeg2/yuv422.mov | - | - | - | 50% | 64% | 79% | 100% | 71% (3 wrong) |
| mpeg1/bidirectional.mkv | 71% | 50% | 14% | 50% | 64% | 36% | 100% | 86% (1 wrong) |
| mpeg1/low_quantizer.avi | 79% | 50% | 14% | 93% | 71% | 79% | 100% | 71% |
| mpegts/h264_open_gop.ts | 73% | 50% | 17% | 83% | 63% | 70% | 100% | 47% |
| mpegts/hevc.ts | 80% | 44% | 16% | 64% | 48% | 56% | 100% | 36% |
| mpegts/mpeg2.m2ts | 80% | 48% | 16% | 64% (7 wrong) | 68% | 80% | 100% | 88% (2 wrong) |
| mpegts/mpeg4.ts | 71% | 43% | 7% | 43% (5 wrong) | 64% | 79% | 100% | 36% (8 wrong) |
| mpegps/ac3.vob | 76% | 44% | 12% | 92% | 64% (7 wrong) | 76% (4 wrong) | 100% | 48% (8 wrong) |
| mpegps/h264.vob | 71% | 29% | - | 29% | 7% | 14% | 100% | 86% |
| mpegps/mpeg1.mpg | 71% | 50% | 14% | 50% | 64% | 86% | 100% | 64% (4 wrong) |
| mpegps/mpeg2.vob | 76% | 44% | 12% | 92% | 64% (7 wrong) | 76% (4 wrong) | 100% | 64% |
| **mean** | 64% | 35% | 8% | 50% | 41% | 45% | 98% | 46% |
