#!/usr/bin/env bash
set -euo pipefail

usage() {
  cat <<'USAGE'
usage: VENV=venv-aot WORK=scratch/ models/export/litert_aot_mediatek.sh in.tflite out.tflite [apply_plugin flags]
Compiles a .tflite ahead of time for the MediaTek Dimensity 9400 (MT6991) NPU with LiteRT's MediaTek
compiler plugin and the NeuroPilot host SDK. The output holds one DISPATCH_OP per NPU partition and runs
through LiteRT's CompiledModel with the NPU accelerator (dispatch library only; no on-device compile).

Setup (Linux x86_64 only, Python 3.12; the SDK package downloads NeuroPilot v8/v9 host libraries, 66 MB):
  uv venv --python 3.12 venv-aot && VIRTUAL_ENV=venv-aot uv pip install ai-edge-litert==2.4.1 ai-edge-litert-sdk-mediatek==2.4.1

The 2.4.1 plugin loads the SDK from the relative path external/neuro_pilot/v8_latest/host/lib, so this runs
from a WORK dir holding that link. It writes its DLA scratch files to MTKNN_ADAPTER_DLA_DIR (default /tmp).
The "mvpu ... cannot open" and "OpenCL" errors in its log are the compiler skipping its MVPU target; harmless.
USAGE
}
[ "$#" -ge 2 ] || { usage >&2; exit 2; }
VENV=$(realpath "${VENV:?set VENV to the venv}")
WORK=$(realpath -m "${WORK:?set WORK to a scratch dir}")
in=$(realpath "$1"); out=$(realpath -m "$2")
T=$VENV/lib/python3.12/site-packages/ai_edge_litert
SDK=$VENV/lib/python3.12/site-packages/ai_edge_litert_sdk_mediatek/data/v8_0_10
mkdir -p "$WORK/external/neuro_pilot" "$WORK/dla"
ln -sfn "$SDK" "$WORK/external/neuro_pilot/v8_latest"
export MTKNN_ADAPTER_DLA_DIR=$WORK/dla LD_LIBRARY_PATH=$SDK/host/lib TMPDIR=$WORK
cd "$WORK"
"$T/tools/apply_plugin_main" --cmd=apply --model="$in" --o="$out" \
  --soc_manufacturer=MediaTek --soc_model=mt6991 --libs="$T/vendors/mediatek/compiler" "${@:3}"
