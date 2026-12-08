#!/bin/bash
# Downloads the sherpa-onnx helpers (Apache-2.0, prebuilt — nothing to compile) and their models:
#   speaker identification: src-tauri/binaries/sherpa-diarize-<triple>[.exe] +
#     resources/speaker-models/{segmentation.onnx (pyannote 3.0, MIT), embedding.onnx (3D-Speaker ERes2Net, Apache-2.0)}
#   audio clean-up: src-tauri/binaries/sherpa-denoise-<triple>[.exe] + resources/audio-models/denoiser.onnx (DPDFNet-4, Apache-2.0)
#   voice prints: src-tauri/binaries/voiceprint-<triple>[.exe], built from tools/voiceprint (needs Rust; links sherpa-onnx statically)
set -euo pipefail
SHERPA="${SHERPA_VERSION:-v2.0.3}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"; WORK="$ROOT/engines-build"; OUT="$ROOT/src-tauri/binaries"
MODELS="$ROOT/src-tauri/resources/speaker-models"; AMODELS="$ROOT/src-tauri/resources/audio-models"; LIC="$ROOT/src-tauri/resources/licenses"
TRIPLE="${TARGET_TRIPLE:-$(rustc -vV | sed -n 's/host: //p')}"
REL="https://github.com/k2-fsa/sherpa-onnx/releases/download"
mkdir -p "$WORK" "$OUT" "$MODELS" "$AMODELS" "$LIC"
# GitHub's download servers sometimes fail mid-transfer (e.g. "error: 618"); retry and resume.
dl() { # url file
  for i in 1 2 3 4 5 6; do
    curl -fL --retry 3 --retry-delay 3 -C - -o "$2.part" "$1" && mv -f "$2.part" "$2" && return 0
    echo "    download interrupted — retrying ($i/6)…"; sleep $((i * 3))
  done
  return 1
}
EXE=""
case "$TRIPLE" in
  aarch64-apple-darwin) PKG="osx-arm64-static" ;;
  x86_64-apple-darwin)  PKG="osx-universal2-static" ;;
  *windows*)            PKG="win-x64-static-MT-Release"; EXE=".exe" ;;
  x86_64-unknown-linux*) PKG="linux-x64-static" ;;
  *) echo "No prebuilt speaker engine for $TRIPLE"; exit 1 ;;
esac
NAME="sherpa-onnx-$SHERPA-$PKG"
# tar may lack bzip2 support on some Windows setups; Python's tarfile always has it
untar() { # archive dest [member]
  tar -xjf "$1" -C "$2" ${3:+"$3"} 2>/dev/null || { PY=$(command -v python3 || command -v python)
    "$PY" -c "import sys,tarfile; t=tarfile.open(sys.argv[1]); t.extractall(sys.argv[2], members=[m for m in t.getmembers() if len(sys.argv)<4 or m.name==sys.argv[3]])" "$@"; }
}
if [ ! -f "$OUT/sherpa-diarize-$TRIPLE$EXE" ] || [ ! -f "$OUT/sherpa-denoise-$TRIPLE$EXE" ]; then
  [ -f "$WORK/$NAME.tar.bz2" ] || dl "$REL/$SHERPA/$NAME.tar.bz2" "$WORK/$NAME.tar.bz2"
  for tool in offline-speaker-diarization:sherpa-diarize offline-denoiser:sherpa-denoise; do
    src="sherpa-onnx-${tool%%:*}$EXE"; dst="${tool##*:}-$TRIPLE$EXE"
    untar "$WORK/$NAME.tar.bz2" "$WORK" "$NAME/bin/$src"
    cp "$WORK/$NAME/bin/$src" "$OUT/$dst"; chmod +x "$OUT/$dst"
  done
  rm -f "$WORK/$NAME.tar.bz2"
fi
if [ ! -f "$MODELS/segmentation.onnx" ]; then
  dl "$REL/speaker-segmentation-models/sherpa-onnx-pyannote-segmentation-3-0.tar.bz2" "$WORK/seg.tar.bz2"
  untar "$WORK/seg.tar.bz2" "$WORK"
  cp "$WORK/sherpa-onnx-pyannote-segmentation-3-0/model.onnx" "$MODELS/segmentation.onnx"
  cp "$WORK/sherpa-onnx-pyannote-segmentation-3-0/LICENSE" "$LIC/pyannote-segmentation-LICENSE.txt"
fi
[ -f "$MODELS/embedding.onnx" ] || dl "$REL/speaker-recongition-models/3dspeaker_speech_eres2net_base_sv_zh-cn_3dspeaker_16k.onnx" "$MODELS/embedding.onnx"
# voice-print helper (joins voices that are the same person). The sherpa-onnx static libraries are fetched
# here with retries and handed to the crate's build script, which would otherwise download them itself.
if [ ! -f "$OUT/voiceprint-$TRIPLE$EXE" ]; then
  case "$TRIPLE" in
    aarch64-apple-darwin) LIB="osx-arm64-static-lib" ;; x86_64-apple-darwin) LIB="osx-x64-static-lib" ;;
    *windows*) LIB="win-x64-static-MT-Release-lib" ;; *) LIB="linux-x64-static-lib" ;;
  esac
  mkdir -p "$WORK/sherpa-lib"
  [ -f "$WORK/sherpa-lib/sherpa-onnx-$SHERPA-$LIB.tar.bz2" ] || dl "$REL/$SHERPA/sherpa-onnx-$SHERPA-$LIB.tar.bz2" "$WORK/sherpa-lib/sherpa-onnx-$SHERPA-$LIB.tar.bz2"
  if ( cd "$ROOT/tools/voiceprint" && SHERPA_ONNX_ARCHIVE_DIR="$WORK/sherpa-lib" cargo build --release --target "$TRIPLE" ); then
    cp "$ROOT/tools/voiceprint/target/$TRIPLE/release/voiceprint$EXE" "$OUT/voiceprint-$TRIPLE$EXE"
  else
    # don't let this optional step break the installers: ship a stand-in that reports "not available"
    echo "!! voice-print helper failed to build — the app will keep voices as found"
    ( cd "$ROOT/tools/voiceprint-stub" && cargo build --release --target "$TRIPLE" )
    cp "$ROOT/tools/voiceprint-stub/target/$TRIPLE/release/voiceprint$EXE" "$OUT/voiceprint-$TRIPLE$EXE"
  fi
fi
[ -f "$AMODELS/denoiser.onnx" ] || dl "$REL/speech-enhancement-models/dpdfnet4.onnx" "$AMODELS/denoiser.onnx"
[ -f "$LIC/sherpa-onnx-LICENSE.txt" ] || curl -fsL -o "$LIC/sherpa-onnx-LICENSE.txt" https://raw.githubusercontent.com/k2-fsa/sherpa-onnx/master/LICENSE || true
ls -la "$OUT" "$MODELS"
