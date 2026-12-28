#!/usr/bin/env bash
# Clippy for each feature alone and for combinations that share code, so that no module depends on a feature it does not name.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

COMBINATIONS=("" wav aiff adx pcm adpcm adx,adpcm repair,adx flv flv,pcm flv,aac flv,mp3 check,flv repair,flv repair,flv,aac repair,flv,mp3 repair,flv,pcm tags,flv wav,mp3 wav,ac3 repair,wav,mp3 repair,wav,ac3 mpegts mpegts,aac mpegts,mp3 mpegts,ac3 repair,mpegts repair,mpegts,aac repair,mpegts,mp3 repair,mpegts,ac3 tags,mpegts wavpack tta sbc check,sbc repair,sbc cut,sbc nellymoser speex ogg,speex flv,speex repair,ogg,speex cut,ogg,speex flv,nellymoser repair,flv,nellymoser check,wavpack repair,wavpack cut,wavpack repair,tta ape check,ape repair,ape cut,ape tags,ape tags,wavpack tags,tta tags,caf tags,matroska musepack check,musepack tags,musepack asf check,asf hash,asf tags,asf wav,adpcm mp4,adpcm caf,adpcm flac mmap wav,pcm wav,flac containers codecs containers,codecs check check,flac repair repair,wav,pcm repair,aiff repair,flac mp3 aac ac3 ogg vorbis ogg,vorbis repair,mp3 repair,aac repair,ac3 repair,ogg repair,ogg,vorbis opus alac matroska matroska,pcm matroska,wav,adpcm matroska,vorbis matroska,aac matroska,flac,alac matroska,mp3 caf caf,pcm caf,alac,aac caf,ac3 matroska,ac3 repair,matroska,ac3 repair,matroska,aac repair,matroska,mp3 repair,matroska,opus repair,caf,aac repair,wav,aac caf,aiff repair,caf repair,matroska repair,matroska,alac,flac mp4 mp4,aac mp4,ac3 mp4,alac repair,mp4 repair,mp4,aac repair,mp4,alac repair,mp4,aac,alac repair,mp4,flac repair,mp4,mp3 repair,mp4,ac3 repair,caf,alac repair,caf,opus cut cut,wav,pcm cut,aiff,adpcm cut,adx cut,flac cut,mp3 cut,aac cut,ac3 cut,ogg cut,ogg,vorbis cut,ogg,opus cut,ogg,flac cut,mp4 cut,mp4,aac cut,mp4,flac cut,mp4,opus cut,caf cut,caf,alac cut,matroska cut,matroska,flac cut,matroska,opus cut,containers cut,codecs tags tags,ogg tags,flac tags,mp4 tags,repair,ogg tags,mp3 tags,ac3 fingerprint fingerprint,wav,pcm hash hash,serde fingerprint,serde analyze analyze,wav,pcm simd simd,aac simd,vorbis simd,flac simd,ac3 simd,analyze simd,fingerprint cut,wavpack,ogg repair,ogg,opus)

export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target/features}"
failed=0
for features in "${COMBINATIONS[@]}"; do
    if output="$(cargo clippy -p aldio --no-default-features --features "${features}" -- -D warnings 2>&1)"; then
        echo "PASS [${features}]"
    else
        echo "FAIL [${features}]"
        grep -E '^error' -A8 <<<"${output}" || echo "${output}"
        failed=1
    fi
done
exit "${failed}"
