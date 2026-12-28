#!/usr/bin/env bash
# Clippy for each feature alone and for combinations that share code, so that no module depends on a feature it does not name.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

COMBINATIONS=("" wav aiff adx pcm adpcm adx,adpcm dsd check,dsd repair,dsd cut,dsd tags,dsd au au,adpcm repair,au cut,au repair,adx flv flv,pcm flv,aac flv,mp3 check,flv repair,flv repair,flv,aac repair,flv,mp3 repair,flv,pcm tags,flv tags,avi wav,mp3 wav,ac3 repair,wav,mp3 repair,wav,ac3 mpegts mpegts,aac mpegts,mp3 mpegts,ac3 mpegts,opus mpegts,dts repair,mpegts,dts cut,mpegts,dts wav,dts repair,wav,dts cut,wav,dts repair,mpegts,opus cut,mpegts,opus repair,mpegts repair,mpegts,aac repair,mpegts,mp3 repair,mpegts,ac3 tags,mpegts mpegps mpegps,mp3 mpegps,ac3 check,mpegps repair,mpegps cut,mpegps avi avi,mp3 avi,adpcm check,avi repair,avi repair,avi,mp3 repair,avi,ac3 repair,avi,aac repair,avi,dts repair,mpegps repair,mpegps,ac3 repair,mpegps,mp3 cut,avi wavpack tta dts check,dts repair,dts cut,dts tags,dts hash,dts sbc check,sbc repair,sbc cut,sbc truehd check,truehd repair,truehd cut,truehd matroska,truehd repair,matroska,truehd cut,matroska,truehd gsm wav,gsm caf,gsm aiff,gsm repair,gsm cut,gsm tags,gsm check,gsm gsm,aac,repair repair,wav,gsm repair,mp4,gsm cut,wav,gsm cut,caf,gsm nellymoser speex ogg,speex flv,speex repair,ogg,speex cut,ogg,speex flv,nellymoser repair,flv,nellymoser cut,flv cut,flv,aac cut,mpegts cut,mpegps cut,mpegps,ac3 cut,mpegts,aac cut,mpegts,mp3 cut,mpegts,ac3 check,wavpack repair,wavpack cut,wavpack repair,tta cut,tta ape check,ape repair,ape cut,ape tags,ape tags,wavpack tags,tta tags,caf tags,matroska matroska,wavpack cut,matroska,wavpack musepack musepack,mp3 simd,musepack check,musepack repair,musepack cut,musepack tags,musepack asf check,asf hash,asf tags,asf wav,adpcm mp4,adpcm caf,adpcm flac mmap wav,pcm wav,flac containers codecs containers,codecs check check,flac repair repair,wav,pcm repair,wav,adpcm repair,aiff repair,flac mp3 aac ac3 ogg vorbis ogg,vorbis repair,mp3 repair,aac repair,ac3 repair,ogg repair,ogg,vorbis opus alac matroska matroska,pcm matroska,wav,adpcm matroska,vorbis matroska,aac matroska,flac,alac matroska,mp3 caf caf,pcm caf,flac caf,alac,aac caf,ac3 matroska,ac3 repair,matroska,ac3 repair,matroska,aac repair,matroska,mp3 repair,matroska,opus repair,matroska,wavpack repair,caf,aac repair,wav,aac caf,aiff repair,caf repair,matroska repair,matroska,alac,flac mp4 mp4,aac mp4,ac3 mp4,alac repair,mp4 repair,mp4,aac repair,mp4,alac repair,mp4,aac,alac repair,mp4,flac repair,mp4,mp3 repair,mp4,ac3 repair,caf,alac repair,caf,opus cut cut,wav,pcm cut,wav,mp3 cut,wav,ac3 cut,aiff,adpcm cut,adx cut,flac cut,mp3 cut,aac cut,ac3 cut,ogg cut,ogg,vorbis cut,ogg,opus cut,ogg,flac cut,mp4 cut,mp4,aac cut,mp4,flac cut,mp4,opus cut,caf cut,caf,alac cut,caf,flac repair,caf,flac cut,matroska cut,matroska,flac cut,matroska,opus cut,containers cut,codecs tags tags,ogg tags,flac tags,mp4 tags,repair,ogg tags,mp3 tags,ac3 fingerprint fingerprint,wav,pcm hash hash,serde fingerprint,serde analyze analyze,wav,pcm simd simd,aac simd,vorbis simd,flac simd,ac3 simd,analyze simd,fingerprint containers,codecs,check,fingerprint,tags,simd cut,wavpack,ogg repair,ogg,opus)

# Processors without an operating system: 32 bits, no `std`. What needs files is left out.
readonly BARE_TARGET=thumbv7em-none-eabihf
readonly BARE_FEATURES="alloc,containers,codecs,check,hash,analyze,fingerprint"
BARE_COMBINATIONS=("" pcm adpcm gsm nellymoser flac mp3 aac ac3 alac vorbis opus wavpack ape sbc speex truehd musepack codecs containers check hash analyze fingerprint serde serde,check,analyze serde,hash,simd serde,fingerprint "${BARE_FEATURES}")

# Browsers, where bytes come from memory: also without `std`.
readonly BROWSER_TARGET=wasm32-unknown-unknown

# Each check only builds this crate, mostly on one core, so several of them run at the same time, each with a directory of its own.
WORKERS="$(nproc)"
readonly WORKERS
readonly WORKER="${1:-}"
if [[ -z "${WORKER}" ]]; then
    pids=()
    for ((worker = 0; worker < WORKERS; worker++)); do
        scripts/check_features.sh "${worker}" &
        pids+=("$!")
    done
    failed=0
    for pid in "${pids[@]}"; do
        wait "${pid}" || failed=1
    done
    exit "${failed}"
fi
export CARGO_TARGET_DIR="../target/features/${WORKER}"
failed=0
count=0

# run NAME COMMAND...
run() {
    local name="$1" output
    shift
    ((count++ % WORKERS == WORKER)) || return 0
    if output="$("$@" 2>&1)"; then
        echo "PASS [${name}]"
    else
        echo "FAIL [${name}]"
        grep -E '^error' -A8 <<<"${output}" || echo "${output}"
        failed=1
    fi
}

for features in "${COMBINATIONS[@]}"; do
    run "${features}" cargo clippy -p audia --no-default-features --features "std,${features}" -- -D warnings
done
for features in "${BARE_COMBINATIONS[@]}"; do
    run "without std: ${features}" cargo clippy -p audia --no-default-features --features "alloc,${features}" --target "${BARE_TARGET}" -- -D warnings
done
run "WebAssembly" cargo clippy -p audia --no-default-features --features "${BARE_FEATURES}" --target "${BROWSER_TARGET}" -- -D warnings
# On this computer, with the mathematics of `libm`.
run "without std: tests" cargo test -p audia --test without_std --no-default-features --features "${BARE_FEATURES},simd"
exit "${failed}"
