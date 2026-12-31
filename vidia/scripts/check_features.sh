#!/usr/bin/env bash
# Clippy for each feature alone and for combinations that share code, so that no module depends on a feature it does not name.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

COMBINATIONS=(
    "" mp4 mkv avi mpegts mpegps flv ogg ivf asf mxf
    h264 hevc av1 vp9 vp8 mpeg4 h263 msmpeg4 mpeg2 vc1 theora ffv1 prores dnxhd dv mjpeg sound
    check similar quality serde,similar containers codecs
    mpegts,mpeg2 check,mp4,h264 check,mp4,sound similar,mp4,h264 quality,mp4,h264
    hardware hardware,vc1 hardware,containers,codecs,check encode-hardware encode-hardware,transcode,mp4
    encode-h264 encode-hevc encode-av1 encode-mpeg4 encode-mpeg2 encode-ffv1 encode-vp9 encode-mjpeg encode-vp8 mux-mp4 mux-avi mux-mkv mux-ivf encode
    repair,mp4 repair,h264 repair,mpeg2 repair,mp4,h264 repair,mp4,hevc repair,mp4,av1 repair,mp4,av1,sound repair,mkv,vp9 repair,mpegts,h264 repair,flv,h264 repair,mkv,sound
    edit edit,mp4 edit,mp4,h264 edit,mkv,hevc edit,avi,mpeg4 edit,mpegts,mpeg2 edit,ogg,theora edit,flv edit,ivf,vp8 edit,asf,vc1 check,edit,mpegps
    convert convert,mp4,h264 convert,mkv,hevc convert,mpegts,mkv,mpeg4
    smart-cut smart-cut,mp4,mkv
    transcode transcode,mp4,h264,encode-h264 transcode,mkv,vp9,encode-av1
    containers,codecs,check containers,codecs,check,similar,mmap,serde containers,codecs,similar,mmap containers,codecs,check,repair containers,codecs,check,similar,repair,mmap
    containers,codecs,edit containers,codecs,check,edit containers,codecs,convert containers,codecs,transcode,encode containers,codecs,check,similar,transcode,encode-h264,encode-hevc,encode-av1,encode-vp9,mmap,serde
    mp4,mkv mp4,h264 mkv,vp9 mp4,mkv,avi,h264,hevc,mpeg4 containers,h264,hevc check,containers check,codecs codecs,encode
    repair,theora repair,mkv,ffv1 repair,mp4,prores check,mp4,dnxhd similar,ogg,theora check,asf,vc1 similar,vc1 repair,asf repair,vc1 repair,asf,mpeg4 check,avi,msmpeg4 mxf,mpeg2 check,mxf,dnxhd check,avi,dv edit,dv edit,mxf convert,mxf,prores
)

# several at once, each with a target directory of its own, as cargo locks it
JOBS="${JOBS:-6}"
TARGET="${CARGO_TARGET_DIR:-../target/features}"

check() {
    local features="$1" output
    if output="$(cargo clippy -p vidia --no-default-features --features "${features}" -- -D warnings 2>&1)" && ! grep -q '^warning' <<<"${output}"; then
        echo "PASS [${features}]"
    else
        echo "FAIL [${features}]"
        grep -E '^(error|warning)' -A8 <<<"${output}" || echo "${output}"
        return 1
    fi
}

check_part() {
    local part="$1" index failed=0
    export CARGO_TARGET_DIR="${TARGET}/${part}"
    for ((index = part; index < ${#COMBINATIONS[@]}; index += JOBS)); do
        check "${COMBINATIONS[index]}" || failed=1
    done
    return "${failed}"
}

pids=()
for ((part = 0; part < JOBS; part++)); do
    check_part "${part}" &
    pids+=("$!")
done
failed=0
for pid in "${pids[@]}"; do
    wait "${pid}" || failed=1
done
exit "${failed}"
