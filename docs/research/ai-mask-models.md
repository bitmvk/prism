# AI mask models for Select Subject / Select Background

Researched 2026-12-06. Tags: **VERIFIED** (read or hashed from the source, URL given), **INFERRED** (derived from verified facts, reasoning given), **UNVERIFIED** (not checked).

Scratch downloads and parse scripts live in the session scratchpad, not in the repo.

## 1. Summary

- **Shipped:** IS-Net (`isnet-general-use`), the fast model. Phones run `isnet-fp16.tflite` on the GPU (~165 ms, IoU 0.986 against full precision); desktop runs the rembg ONNX file. Section 2 has the model, section 3 the LiteRT files, section 5 the NPU study.
- **NPU (Dimensity 9400):** every 8-bit-activation IS-Net file computes a wrong mask there (IoU ≈ 0.39); int16 activations with int8 weights (`isnet-a16w8`) run at 120 ms, IoU 0.953. Section 5.
- **People model:** undecided (section 4).
- **Medium and heavy models, edge refinement:** sections 6 and 7. BEN2 Base (heavy) as LiteRT files: section 8.
- **Edge refinement with FBA Matting:** tiled LiteRT files (512 and 1024), GPU-clean; on the desktop GPU, fp16 matches PyTorch on the same tiles to a mean band MAD of ≤ 0.0025. Section 9.

## 2. IS-Net (DIS "isnet-general-use")

| Field | Value | Status |
|---|---|---|
| Code repo | https://github.com/xuebinqin/DIS | VERIFIED |
| Code license | Apache-2.0 (`LICENSE.md`; README says code and evaluation use Apache 2.0) | VERIFIED |
| Dataset terms | DIS5K: "available for non-commercial use in research or educational purpose"; commercial use prohibited without permission. Distribution prohibited. | VERIFIED (`DIS5K-Dataset-Terms-of-Use.pdf`) |
| Weights license | Not stated in the DIS repo | UNVERIFIED |
| Paper | arXiv 2203.03041, ECCV 2022, "Highly Accurate Dichotomous Image Segmentation" | VERIFIED |
| Weights | `isnet.pth` (academic, DIS5K) and `isnet-general-use.pth` (Google Drive / Baidu links in README) | VERIFIED |
| General-use training set | Not documented in the README I read | UNVERIFIED |
| ONNX found | rembg release `v0.0.0`, `isnet-general-use.onnx`, 178,648,008 bytes, sha256 `60920e99c45464f2ba57bee2ad08c919a52bbf852739e96947fbb4358c0d964a`. Third-party conversion. rembg's README points to github.com/xuebinqin/DIS and says weights carry their own licenses. | VERIFIED (downloaded and hashed) |
| Opset / producer | opset 13, PyTorch 1.13.1, ir 7 | VERIFIED (parse) |
| Input | `input_image`, float32, `[1,3,1024,1024]`, static | VERIFIED (graph) |
| Outputs | 12 total. Index 0 `output_image` = final map, produced by `Sigmoid`, so **already sigmoid**. Indices 1-5 are the other sigmoid side maps. The rest are intermediate feature maps. | VERIFIED (graph; forward returns `F.sigmoid(d1..d6)`, `models/isnet.py`) |
| Preprocess | Read as uint8 RGB; `F.upsample` bilinear to 1024x1024 (squashed); **cast back to uint8 (truncates)**; divide by 255; normalize with mean 0.5, std 1.0 on each channel | VERIFIED (`IS-Net/Inference.py`) |
| Postprocess | Min-max normalize the map, resize to source size | VERIFIED (`Inference.py`) |
| Parameters | 44.02 M (sum of initializers) | VERIFIED (parse) |
| Compute | 159.7 GMACs (conv layers, at 1024) | INFERRED (graph) |
| Accuracy (paper's IS-Net row) | DIS-VD maxF 0.791, wF 0.717, MAE 0.074, HCE 1116. DIS-TE1..4 maxF 0.740 / 0.799 / 0.830 / 0.827 | VERIFIED as reported in a later DIS paper's comparison table, not checked against the DIS paper itself (its PDF is too large for the fetch tool). Presumably the academic `isnet.pth`, not the general-use checkpoint (INFERRED). |
| Accuracy (general-use checkpoint) | No published numbers found | UNVERIFIED |
| Op set | Conv (3x3 only), Relu, MaxPool, Concat, Resize (bilinear), Sigmoid, Add, Slice, Shape | VERIFIED (graph) |

**Notes**

- **Why it ships:** chosen for the app by the owner. Settings shows its weights licence as unstated (above), and DIS5K's non-commercial terms are an open question for weights trained on it.
- **Preprocessing:** the uint8 cast in `Inference.py` must be copied exactly (VERIFIED).
- **Desktop (ONNX Runtime, this dev machine, 1024², warm):** Python ORT 1.32 1.8 s; Prism's Rust runner (`ort` rc.15) 1.2 s.
- **Open:** the DIS-VD / DIS-TE numbers above are not from the DIS paper, and the general-use checkpoint has no published numbers.

## 3. IS-Net as LiteRT files (2026-12-07)

IS-Net (the rembg `isnet-general-use.onnx` from section 2) converted to `.tflite` for the LiteRT CPU, GPU and MediaTek NPU paths, with the accuracy cost of each precision measured. Script: `models/export/isnet_litert.py` (header has the pinned setup). Photo ids: `models/export/isnet_litert_photos.json`. Files are written to `target/models/` and are not committed.

**Recommendation**

| Target | File | Why |
|---|---|---|
| CPU | `isnet-int8.tflite` | 4x faster than fp32 on the dev machine (0.37 s vs 1.45 s, 4 threads), mean IoU 0.969. Use `isnet-int8-mixed.tflite` (0.58 s, IoU 0.986) if mask edges matter more than speed. |
| GPU | `isnet-fp16.tflite` | Same masks as fp32 (IoU 0.9999) at half the size. The GPU delegate computes in fp16 anyway. |
| NPU (Dimensity 9400) | `isnet-a16w8`, if any | 8-bit activations give wrong masks there (IoU ≈ 0.39); a16w8 runs at 120 ms, IoU 0.953. Section 5. |

`isnet-int8-dynamic.tflite` is not recommended: its mean IoU is fine, but one photo drops to 0.59.

**Files** (all float32 I/O; the quantised files quantise and dequantise inside the graph)

| File | Bytes | sha256 |
|---|---|---|
| `isnet-fp32.tflite` | 176,091,464 | `1f03e02874604c1898a66813b98c3cab698bde414251c39eea11f4b8010f5d6c` |
| `isnet-fp16.tflite` | 88,126,408 | `001d16cb689b9ba5f65bb1b526167bacca2788fe7862b20c6c3547358c52ea8d` |
| `isnet-int8.tflite` | 44,495,344 | `c6a70af191c506762c4b8e8ddb6886164db14843c64fb21c55fdfb765f0bb206` |
| `isnet-int8-mixed.tflite` | 44,900,432 | `1c0498a2ac69c270f314442bb3f17fc1897912a92b1b9d76e0db8f7d904060bb` |
| `isnet-int8-dynamic.tflite` | 44,297,696 | `7726c8a465eaeb83b291958922f99a49fcc042ea4c513bfc10c1d19a8646a4b0` |

The hashes are for this export run; the script's calibration and onnx2tf output should reproduce them but a different package build may not.

**I/O, same for all five files**

- Input `input_image`, float32, `[1,3,1024,1024]`, NCHW, RGB, `x/255 - 0.5`. Same as the ONNX. onnx2tf makes the graph NHWC inside, so the graph starts with one `TRANSPOSE`.
- Output `output_image`, float32, `[1,1,1024,1024]`, already sigmoid, same as ONNX output 0. The converter produces `[1,1024,1024,1]`. With one channel the memory layout is identical, so the script appends a `RESHAPE` that only changes the declared shape.
- Signature `serving_default`: input `input_image`, output `output_image`.
- Ops: CONV_2D 114, CONCATENATION 50, RESIZE_BILINEAR 34, MAX_POOL_2D 33, ADD 11, TRANSPOSE, PAD, LOGISTIC, RESHAPE. fp16 adds 114 DEQUANTIZE (weights). `int8` adds 63 QUANTIZE (one at the input, the rest requantise between layers) and 1 DEQUANTIZE. The model has 12 ONNX outputs; only `output_image` is converted, so the other side maps are gone.

**Accuracy** against the ONNX model on CPU (onnxruntime 1.26, same preprocessing, min-max normalised), 30 COCO val2017 photos (CC BY / CC BY-SA; people, animals, vehicles, furniture, food, bottles, cups and similar objects, each picked for one large annotated object), masks thresholded at 0.5. Calibration used 128 other photos. Time is the median over 30 runs, 4 threads, `ai-edge-litert` 2.3.0 with XNNPACK, on a machine that was not idle; ONNX Runtime takes 1.45 s for the same run.

| File | MB | Mean IoU | Worst IoU | MAE | ms / run | Passes (IoU ≥ 0.95, MAE ≤ 0.02) |
|---|---|---|---|---|---|---|
| `isnet-fp32` | 176.1 | 1.0000 | 1.000 | 0.0000 | 1448 | yes |
| `isnet-fp16` | 88.1 | 0.9999 | 1.000 | 0.0000 | 1444 | yes |
| `isnet-int8` | 44.5 | 0.9693 | 0.904 | 0.0115 | 372 | yes |
| `isnet-int8-mixed` | 44.9 | 0.9855 | 0.943 | 0.0056 | 582 | yes |
| `isnet-int8-dynamic` | 44.3 | 0.9711 | 0.590 | 0.0094 | 473 | yes, but worst photo is bad |

Single thread: fp32 5.5 s, int8 1.4 s, int8-mixed 2.2 s, dynamic 1.7 s. fp16 is no faster than fp32 on this CPU, it only halves the file.

IoU here is agreement with the fp32 model, not with a ground-truth mask. The calibration photos are COCO, so product shots on plain backgrounds are less covered.

**Quantisation attempts** (static int8, calibration photos = n, IoU and MAE on the same 30 photos)

| Attempt | Mean IoU | Worst IoU | MAE |
|---|---|---|---|
| Default, n=32 | 0.9467 | 0.801 | 0.0139 |
| Default, n=128 (shipped as `isnet-int8`) | 0.9693 | 0.904 | 0.0115 |
| Default, n=212 | 0.9674 | 0.896 | 0.0107 |
| Per-tensor weights, n=128 | 0.9673 | 0.891 | 0.0126 |
| OCTAV weight ranges, n=128 | 0.9679 | 0.902 | 0.0110 |
| MSE weight ranges, n=128 | 0.9648 | 0.864 | 0.0094 |
| Symmetric int8 activations, n=128 | 0.9198 | 0.688 | 0.0220 |
| First conv in float, n=32 | 0.9447 | 0.783 | 0.0138 |
| Sigmoid in float, n=128 | 0.9693 | 0.904 | 0.0113 |
| Final resize and sigmoid in float, n=128 / 212 | 0.9742 / 0.9753 | 0.882 / 0.915 | 0.0099 / 0.0093 |
| Output head in float (side conv, resize, sigmoid), n=32 / 64 / 128 / 212 | 0.9721 / 0.9740 / 0.9654 / 0.9710 | 0.896 / 0.849 / 0.791 / 0.879 | 0.0107 / 0.0077 / 0.0091 / 0.0084 |
| Head and last decoder stage `stage1d` in float, n=128 (shipped as `isnet-int8-mixed`) | 0.9855 | 0.943 | 0.0056 |
| Same, n=212 | 0.9838 | 0.940 | 0.0057 |
| Head, `stage1d`, `stage2d` in float, n=128 | 0.9867 | 0.935 | 0.0048 |
| Head, `stage1d`, `stage1`, first conv in float, n=128 | 0.9839 | 0.943 | 0.0057 |
| int16 activations, int8 weights, n=32 (3 photos only) | 0.9915 | 0.987 | 0.0020 |

- **The default already passes once calibrated on 128 photos.** 32 photos is not enough; 212 is no better than 128. Per-channel weights are a small gain over per-tensor. The weight-range algorithms do not help.
- **The error is in the activations, mostly in the last decoder stage** (`stage1d`, 512x512, 64 channels). Keeping it in float gains about 0.016 IoU and halves the MAE for 0.4 MB and about 1.6x the run time. It is a float conv at 512x512, so it would run on the CPU or in fp16 rather than on an NPU.
- **int16 activations (A16W8) are accurate but unusable on the CPU:** 108 s per run, probably because LiteRT's CPU has no fast int16 conv kernel (INFERRED). Only worth trying if the NeuroPilot compiler supports it (UNVERIFIED), and the recipe needs symmetric activations. With asymmetric int16 activations the quantizer quietly produced an unquantised 176 MB file.

**What did not work, or needed a workaround**

- **Toolchain.** Converted from the ONNX with onnx2tf 2.6.9. litert-torch was not tried: the PyTorch weights are on Google Drive, and the ONNX route converted cleanly. Quantised with `ai-edge-quantizer` 0.10.1 (it prints a deprecation notice pointing to `litert-quantizer`; not tried).
- **onnx2tf needs the `onnxsim` binary on PATH.** Without it the graph keeps dynamic shape ops (SHAPE, GATHER, FILL) and the output shape reads `[1,1,1,1]`. The script puts the venv's `bin` first on PATH.
- **onnx2tf's own fp16 file is not usable.** Input and output are fp16 and the CPU interpreter refuses it ("CONV_2D failed to prepare"). The script makes fp16 weights with the quantizer instead, which keeps float32 I/O.
- **The quantizer's default int8 output has int8 input and output** (scale 1/256). Float I/O needs `no_quantize` entries for the INPUT and OUTPUT ops, which the script adds. The output tensor is then named `output_image_dequant`, and the script renames it.
- **Editing the flatbuffer.** The quantizer stores big constants after the flatbuffer; the script inlines them before adding the `RESHAPE`, otherwise the file fails to load ("constant buffer out of range offset").
- **Untested:** GPU and NPU. This machine has no LiteRT GPU or NeuroPilot path. Open risks for the NPU: whether NeuroPilot compiles the 63 requantise ops, the leading `TRANSPOSE` and the trailing float `RESHAPE` on-device, and whether per-channel conv weights are accepted. If the transpose is a problem, convert without `-kat input_image`, which should give an NHWC input `[1,1024,1024,3]` (UNVERIFIED; interleaved RGB is also how the app holds pixels).

## 4. People model: candidates considered (undecided)

**Not chosen.** The owner will pick a people (portrait matting) model later. Nothing here is converted, hosted or in the catalog. Notes from a first pass, 2026-12-07:

| Candidate | Notes | Licence evidence |
|---|---|---|
| MODNet, photographic portrait matting (https://github.com/ZHKKKe/MODNet) | 6.5 M params (MobileNetV2), matting output, official ONNX (opset 11, any input size). Last commit 2022. Training-data terms not checked. | README: "The code, models, and demos in this repository … are released under the Apache License 2.0" (VERIFIED) |
| RobustVideoMatting | GPL-3.0 | VERIFIED (GitHub API) |
| rembg `u2net_human_seg` | 320 px segmentation, not matting | Repo Apache-2.0; weights terms not stated (UNVERIFIED) |
| MediaPipe selfie segmenters | 256×256 input, coarse on photos | Repo Apache-2.0; model-card terms UNVERIFIED |
| PP-HumanSeg v2 / PP-Matting (PaddleSeg) | Low-resolution segmentation, or a Paddle → ONNX conversion with no mobile-size variant | Repo Apache-2.0; weights terms UNVERIFIED |

## 5. IS-Net int8 on the MediaTek NPU (2026-12-07)

**The problem.** Settings' performance test on the owner's phone (vivo X200 Pro, Dimensity 9400 / MT6991, LiteRT 2.4.1 on-device (JIT) MediaTek compiler plugin) gave, for section 3's files, IoU against the fp32 CPU mask:

| File | CPU | GPU | NPU |
|---|---|---|---|
| `isnet-fp32` | 1.3 s (reference) | 174 ms, 0.993 | 180 ms, 0.987 |
| `isnet-fp16` | 1.2 s, 1.000 | 169 ms, 0.986 | 167 ms, 0.987 |
| `isnet-int8` | 244 ms, 0.902 | 173 ms, 0.907 | **66 ms, 0.385** |
| `isnet-int8-mixed` | 393 ms, 0.951 | 193 ms, 0.955 | **73 ms, 0.350** |

The NPU runs int8 2.5x faster than the GPU, but the mask is wrong, while the same files are right on the CPU and GPU. Float files gain nothing on the NPU, because the plugin always asks the compiler to compute float in fp16 (`NeuronModel_relaxComputationFloat32toFloat16(model, true)` in [`compile_model.cc`](https://github.com/google-ai-edge/LiteRT/blob/v2.4.1/litert/vendors/mediatek/compiler/compile_model.cc)). Goal: an IS-Net file that runs on this NPU at int8-like speed with IoU ≥ 0.95 against fp32 (≥ 0.90 worst case on the 30-photo set).

This section has the findings, the candidate files that split the possible causes, and how to read the phone's results. The phone results are not in yet.

**Findings** (LiteRT source at tag `v2.4.1`, the version of Prism's prebuilts, `scripts/fetch-litert.sh`)

- **The plugin maps int8 tensors by their zero point** ([`neuron_utils.cc`](https://github.com/google-ai-edge/LiteRT/blob/v2.4.1/litert/vendors/mediatek/compiler/legalizations/neuron_utils.cc), `GetNeuronTensorType`): int8 per-tensor with zero point ≠ 0 → `NEURON_TENSOR_QUANT8_ASYMM_SIGNED`; **int8 per-tensor with zero point 0 → `NEURON_TENSOR_QUANT8_SYMM`**; int8 per-channel with all-zero zero points → `NEURON_TENSOR_QUANT8_SYMM_PER_CHANNEL`; uint8 → `NEURON_TENSOR_QUANT8_ASYMM`; int16 per-tensor zero point 0 → `NEURON_TENSOR_QUANT16_SYMM`; int64 constants (a16w8 biases) are cast to int32 (`operand_map.cc`). Only TRANSPOSE_CONV inputs are forced to ASYMM_SIGNED. VERIFIED (source). In NNAPI, whose types Neuron mirrors, `TENSOR_QUANT8_SYMM` is a weight type, not an activation type (INFERRED from the NNAPI type list; Neuron's own rules for it are not public). Before commit [`0cd3ef8`](https://github.com/google-ai-edge/LiteRT/commit/0cd3ef88f4) (2026-07-21, "Improve MTK NPU backend's quantization handling") every int8 per-tensor tensor became QUANT8_SYMM whatever its zero point; 2.4.1's plugin binary has that commit's strings (`UInt16 is not supported.`), so it has the fix and the zero-point-0 rule above. Same code on `main` today. VERIFIED.
- **`isnet-int8` has exactly three zero-point-0 activations:** the quantized input and the TRANSPOSE and PAD in front of the first conv (scale 0.00392 ≈ 1/255 for the input range −0.5..0.5). Every other activation has a non-zero zero point, mostly −128 (ReLU outputs). VERIFIED (flatbuffer).
- **QUANTIZE is passed through as `NEURON_QUANTIZE`** ([`create_model.cc`](https://github.com/google-ai-edge/LiteRT/blob/v2.4.1/litert/vendors/mediatek/compiler/create_model.cc)), including int8→int8 requantizes. `isnet-int8` has 62 of them: ai-edge-quantizer gives each CONCATENATION, MAX_POOL_2D and RESIZE_BILINEAR one shared input/output scale and inserts a requantize where a producer's scale differs. `NeuronAdapter.h` marks `NEURON_QUANTIZE` "NNAPI level 30"; NNAPI's QUANTIZE takes a float input (UNVERIFIED: from the NNAPI spec as remembered, not re-read here). Concat, resize and max pool themselves need nothing special from the plugin.
- **Known bug in the same compiler stack:** [LiteRT #12804](https://github.com/google-ai-edge/LiteRT/issues/12804) (open), MT6989, AOT with plugin 2.4.0: an int8 BATCH_MATMUL whose left input has zero point −128 is wrong for most rows at a reduction length of 4,096, right at 128. The reporter suspects the zero-point correction term. IS-Net's convs reduce over up to 3×3×1024 = 9,216 inputs, all with activation zero point −128. Not a conv report, so it is a lead, not a match (INFERRED).
- **The plugin supports** int8, uint8, int16 (per-tensor), per-channel weights, and every op IS-Net uses (CONV_2D, CONCATENATION, RESIZE_BILINEAR with `half_pixel_centers`, MAX_POOL_2D, ADD, PAD, TRANSPOSE, RESHAPE, LOGISTIC, QUANTIZE, DEQUANTIZE): [`MediaTek_Neuro_Compiler.md`](https://github.com/google-ai-edge/LiteRT/blob/v2.4.1/litert/vendors/mediatek/compiler/MediaTek_Neuro_Compiler.md). Block-wise quantization is not supported. Partitioning also asks the Neuron compiler per op (`UseGetSupportedOperations`, default on).
- **JIT and AOT use different compiler options.** On the phone, the plugin compiles with `--opt-accuracy --opt 3` ([`neuron_adapter_api.h`](https://github.com/google-ai-edge/LiteRT/blob/v2.4.1/litert/vendors/mediatek/neuron_adapter_api.h), `JitCompileOptions`). AOT uses the SDK default.
- **AOT for MT6991 works on Linux x86_64.** [`ai-edge-litert-sdk-mediatek`](https://pypi.org/project/ai-edge-litert-sdk-mediatek/) 2.4.1 is a 4.6 KB sdist that downloads the NeuroPilot host SDK (66 MB, v8_0_8, v8_0_10, v9_0_2, v9_0_3; `libneuron_adapter.so` for x86_64). [`supported_soc.csv`](https://github.com/google-ai-edge/LiteRT/blob/v2.4.1/litert/vendors/mediatek/supported_soc.csv) lists MT6991 with NeuroPilot v8 recommended (v9 compatible). `models/export/litert_aot_mediatek.sh` runs `ai_edge_litert/tools/apply_plugin_main` (wheel 2.4.1). Workarounds it needs: the plugin looks for the SDK at the relative path `external/neuro_pilot/v8_latest/host/lib`, so the script runs from a folder holding that link with `LD_LIBRARY_PATH` set (the SDK's `libc++.so.1`); the DLA scratch folder defaults to `/tmp` unless `MTKNN_ADAPTER_DLA_DIR` is set (`--mediatek_dla_dir` did not move it). The compiler's log is full of `libmvpu…: cannot open` / OpenCL errors; those are it skipping its MVPU target, and the compile still succeeds. Each compile takes ~3.5 s. **The output is not deterministic:** three compiles of the same file gave three different hashes, same size ±4 bytes. Every candidate below compiled, all ops in one NPU partition (one `DISPATCH_OP`), including the edge QUANTIZE/DEQUANTIZE and the input TRANSPOSE. So float I/O does not split the graph between CPU and NPU (VERIFIED for AOT; JIT uses the same partitioner, INFERRED). That is why there is no integer-I/O candidate, and why Prism's runner (`litert.rs`, float32/float16 I/O only) is unchanged.
- **The compiled code changes with the zero-point edit.** The AOT files for `isnet-int8` and the zero-point-edited file differ in most bytes, and their headers show the three edited tensors with a different type byte (15 vs 16) and zero point (0 vs −1). So the compiler treats the QUANT8_SYMM input chain differently. Whether that is wrong only the phone can tell.
- **Does an AOT file run through Prism's runner?** Expected yes: `CompiledModel` with the NPU accelerator and the dispatch folder set, as for JIT. Nothing is left to compile, so the plugin should not be needed (INFERRED from the dispatch docs, [`MediaTek_Neuro_Dispatcher.md`](https://github.com/google-ai-edge/LiteRT/blob/v2.4.1/litert/vendors/mediatek/dispatch/MediaTek_Neuro_Dispatcher.md); not run). The risk is a version check between the DLA (compiled with NeuroPilot 8.0.10 host libraries) and the phone's Neuron runtime. #12804's reporter ran files compiled with the 8.0.10 host libraries on an MT6989, and the on-device version check passed.
- **Google's MediaTek NPU segmentation sample** ([litert-samples `image_segmentation/kotlin_npu`](https://github.com/google-ai-edge/litert-samples/tree/main/samples/litert/image_segmentation/kotlin_npu)) ships `selfie_multiclass` as a float model, AOT-compiled per SoC in a Play AI pack. It shows no int8 recipe for MediaTek.
- **ai-edge-quantizer has no MediaTek-specific recipe.** No issue matches this bug. [ai-edge-quantizer #449](https://github.com/google-ai-edge/ai-edge-quantizer/issues/449) notes Google's MediaTek LLMs use "a16w8" with fp16 activations, which the public quantizer cannot produce. Its a16w8 recipe (used here) is int16 activations, and it requires them symmetric.
- **Not checked:** MediaTek's NeuroPilot documentation itself (behind a sign-up), and the phone's own Neuron runtime version.

**Candidates** (hosted on the pre-release [`models-isnet-npu-1`](https://github.com/bitmvk/prism/releases/tag/models-isnet-npu-1); script `models/export/isnet_npu.py`, AOT `models/export/litert_aot_mediatek.sh`). All have float32 I/O and the same tensors as section 3. Host CPU: `ai-edge-litert` 2.3.0, 4 threads, against `isnet-fp32.tflite` (IoU at 0.5 after min-max normalisation), same 30 photos and 128 calibration photos as section 3. "40757" is the performance test's own photo.

| File | What it is / what it tests | Bytes | sha256 | Mean IoU | Worst IoU | MAE | IoU on 40757 |
|---|---|---|---|---|---|---|---|
| `isnet-int8` (section 3, baseline) | as released | 44,495,344 | `c6a70af1…0bb206` | 0.9693 | 0.904 | 0.0115 | 0.904 |
| `isnet-int8-zp` | the three zero-point-0 tensors moved to zero point −1 (same scale; black clips by 0.0025). **Tests QUANT8_SYMM** | 44,495,344 | `fdf1dea36ca3a68a618882f30ef4fb9abd997aea31c4bf7dfb0c106c924c7f9e` | 0.9691 | 0.895 | 0.0111 | 0.895 |
| `isnet-int8-zp-dq` | as `zp`, each of the 62 int8→int8 requantizes split into DEQUANTIZE → QUANTIZE (same numbers). **Tests requantize** | 44,502,680 | `a5e49bb204898253d304f66ac75ab18b1c905ecd750024a2ca8a029b76fc29b7` | 0.9692 | 0.902 | 0.0113 | 0.910 |
| `isnet-int8-zp-norq` | as `zp`, requantizes removed: tensors linked through them share one widened scale; biases rescaled. Requantize-free and all-integer, at an accuracy cost | 44,493,112 | `f9e13b1da873795362bd613145351566139fb102bd9d6e86af44dde38f25bf9f` | 0.9522 | 0.823 | 0.0106 | 0.823 |
| `isnet-uint8-norq` | per-tensor int8 weights, `norq`, then exactly converted to uint8 (activations and weights). The classic NNAPI QUANT8_ASYMM path: ReLU outputs have zero point 0, no int8 at all. **Tests int8 asymmetric (zero point −128, #12804)** | 44,148,952 | `ef21d47e4be8665681f34ea281e5b21ef3832d0a40826c0f47821ac575f3b22c` | 0.9529 | 0.800 | 0.0111 | 0.845 |
| `isnet-a16w8` | int16 symmetric activations, per-channel int8 weights, int64 biases. **Tests the int16 path** | 44,555,008 | `de49b5644d5f831c1a66a1f932f2892bb3201a489efac9067541919b381bc268` | 0.9932 (5 photos) | 0.985 | 0.0013 | 0.985 |
| `isnet-int8-mt6991` | `isnet-int8` unchanged, AOT-compiled for MT6991 (one DISPATCH_OP, NPU only). **Tests the phone's JIT compile vs the host SDK** | 44,946,288 | `16b9d512ac610e317fcf817fb6a4505522cb7a05b7e72e44f0aa995fe854af72` | (NPU only) | | | |

`isnet-int8` sha256: `c6a70af191c506762c4b8e8ddb6886164db14843c64fb21c55fdfb765f0bb206`. For comparison, per-tensor int8 weights alone (`isnet-int8pt`, not hosted): mean 0.9667, worst 0.870, 0.870 on 40757.

- **Host times are not comparable** to section 3: another job kept this machine's load average near 3, so every int8 file took about 1.9 s per run (section 3: 0.37 s). a16w8 took 77 s per run (int16 conv has no fast CPU kernel, section 3), so it was checked on 5 photos only.
- **`norq` costs accuracy** (0.952, worst 0.82): some decoder tensors' scales grow up to 6.5x so they can be shared. `dq` keeps the numbers, at the cost of 62 float hops (fp16 on the NPU).
- **a16w8 bias:** two channels of `stage4d/rebnconvin` (near-dead: max |w| 3e-5) saturate at −2^31. That still fits the plugin's int64→int32 cast and does not affect the host result.
- **Reproducibility:** the `edit` command reproduces the hosted `zp`, `zp-dq`, `zp-norq` and `uint8-norq` files byte for byte from `isnet-int8` / `isnet-int8pt`. `isnet-int8pt` and `isnet-a16w8` come from one min/max calibration, reused for both recipes. AOT is not reproducible byte for byte (above).
- **What failed on the way:** the first `norq` left the conv biases at their old scale (bias scale is input scale × weight scale), and every mask was empty (IoU 0). Fixed in the script.

**Bench cases** (`models/bench.json`, model "IS-Net NPU study"): reference `bench.isnet-npu-fp16` (section 3's fp16 file on the CPU; it matched fp32 at IoU 1.000 on the phone), then `int8` (NPU), `int8-zp`, `int8-zp-dq`, `int8-zp-norq`, `uint8-norq` (CPU and NPU), `a16w8` and `int8-mt6991` (NPU only). The download is 132 MB of section 3 files (under new ids, so downloaded again) plus 267 MB of new files.

**How to read the phone results** (NPU IoU against the fp16 reference; the CPU rows of the same files should match the "IoU on 40757" column within ~0.01, otherwise the file or the app's preprocessing is at fault, not the NPU)

1. **`int8` · NPU** should repeat ≈ 0.385. If it does not, the failure is not stable (a different driver or a cache), and the rest needs a rerun.
2. **`int8-zp` · NPU ≈ its CPU (~0.89):** the cause is the three zero-point-0 tensors mapped to `QUANT8_SYMM`. Fix: nudge zero points off 0 in the export (the `zp` edit, at no accuracy cost) and ship `int8` (or `int8-mixed`) that way; report the plugin bug upstream.
3. **Else `int8-zp-dq` · NPU good:** int8→int8 QUANTIZE (requantize) is mis-compiled. Fix: `zp` + `dq` (lossless), or `norq` if its 62 fewer ops are clearly faster and its accuracy is acceptable.
4. **Else `int8-zp-norq` good but `dq` not:** requantizes in any form are the problem (or the float hops are). `norq` is a working file, but below target on 40757 (0.82). Next: a better shared-scale calibration.
5. **Else `uint8-norq` good, `int8-zp-norq` bad:** the NPU mis-computes int8 asymmetric activations (zero point −128), as in #12804. Fix: uint8 export. Its accuracy (0.953 / worst 0.80) needs work: per-channel uint8 weights (the plugin maps them to `NEURON_EXT_TENSOR_QUANT8_ASYMM_PER_CHANNEL`) cannot be checked on the host CPU.
6. **`a16w8` · NPU good (≈ 0.98):** int16 works whatever the int8 cause. Compare its time with the GPU's 170 ms: it is the accuracy option if it is well under that.
7. **`int8-mt6991` · NPU:** if it loads and is right while `int8` (JIT) is wrong, the phone's on-device compile is at fault (JIT adds `--opt-accuracy --opt 3`). Then AOT files per SoC become the route, and every candidate above can be compiled the same way (all compiled on the host). If it is wrong like JIT, the compiler is not the variable. If it fails to load, record the error (Neuron version mismatch, or Prism's runner trying to recompile).
8. **All NPU rows wrong:** none of the hypotheses. Next step: bisect by layer, with files whose output is an intermediate tensor (e.g. after `stage1`, `stage3`, `stage6`), compared with the CPU, to find the first layer where the NPU diverges.

Also read each row's load time (JIT compile, a16w8 likely slower) and "fully accelerated" (all should be yes).

### Phone results (2026-12-07, vivo X200 Pro, performance test, IoU vs fp16 CPU)

| File | CPU | NPU |
|---|---|---|
| `int8` (JIT) | – | 73 ms, IoU 0.385, load 3.5 s |
| `int8-zp` | 233 ms, 0.902 | 72 ms, 0.388 |
| `int8-zp-dq` | 250 ms, 0.902 | 68 ms, 0.388 |
| `int8-zp-norq` | 254 ms, 0.845 | 59 ms, 0.409 |
| `uint8-norq` | 1.8 s, 0.835 | 64 ms, 0.083 |
| `a16w8` | not run | **120 ms, 0.953, load 4.0 s** |
| `int8-mt6991` (AOT) | – | 76 ms, 0.385, **load 150 ms** |

Reading (section 5's order):
- Not the zero-point-0 mapping, not the requantize ops, and not the zero-point −128 case: every 8-bit-activation file is wrong on the NPU, by about the same amount (mean diff ≈ 0.096), and uint8 is worse.
- Not the phone's own (JIT) compile: the host AOT compile gives the identical wrong mask. Whatever breaks is in MediaTek's 8-bit activation path for some op of this graph, independent of the compile options.
- **16-bit activations work**: `a16w8` is 120 ms against the GPU's ~170 ms, at IoU 0.953 (its CPU agreement on this photo was 0.985, so the NPU loses some precision even here).
- **AOT removes the load cost**: 150 ms against 3–4 s for an on-device compile. AOT files are per SoC, so each supported chip needs its own file.

Decision for IS-Net: stay on the GPU (fp16: 170 ms, IoU 0.986). The NPU's gain (about 50 ms) doesn't pay for the lower accuracy and per-SoC files. Keep a16w8 + AOT as the NPU route to try for the heavier models. Finding the int8 culprit needs per-layer bisection (files that output intermediate tensors); parked.

## 6. Medium and heavy models (2026-12-07, revised)

**Rules (owner, 2026-12-07).** Prism is open source and not sold, so non-commercial training-data terms are acceptable. Exclude only a licence that forbids redistribution of the weights or use in an open-source app. GPL weights would be noted and flagged. BiRefNet is allowed again only without graph surgery (no hand-written op replacement, no reshape rewrite of the kind the BiRefNet Lite port needed). The deciding filter is GPU and/or NPU cleanliness on the owner's Dimensity 9400, converted with a standard tool (litert-torch, ai-edge-torch or onnx2tf).

**Filter used in this section.**
- GPU (VERIFIED, LiteRT v2.4.1 `tflite/delegates/gpu/common/model_builder.cc`, https://github.com/google-ai-edge/LiteRT/blob/v2.4.1/tflite/delegates/gpu/common/model_builder.cc): the builtin ops listed there include BATCH_MATMUL, GATHER, GELU, MEAN, SOFTMAX, SPLIT, TILE, RESIZE_BILINEAR, TRANSPOSE_CONV, LOGISTIC and PAD. Not in the list: GATHER_ND, SCATTER_ND, BROADCAST_TO, ARG_MAX, ERF. Slicing is accepted for 3-D and 4-D tensors only (line 2267). The owner's rules (tensors at most 4-D, GATHER only with 1-D indices) are taken from the brief; the 1-D index rule was not re-read in source.
- NPU (VERIFIED, `litert/vendors/mediatek/compiler/MediaTek_Neuro_Compiler.md`, https://github.com/google-ai-edge/LiteRT/blob/v2.4.1/litert/vendors/mediatek/compiler/MediaTek_Neuro_Compiler.md): supports CONV, DEPTHWISE_CONV, TRANSPOSE_CONV, BATCH_MATMUL, SOFTMAX, GELU, MEAN, SPLIT, TILE, SLICE, STRIDED_SLICE, RESIZE_BILINEAR, LOGISTIC, PRELU, L2 and RMS/LAYER normalisation composites. It has no GATHER, GATHER_ND, SCATTER or POW entry. Any NPU route needs a16w8 with AOT (section 5), and no model in this section has been run that way.
- Fails the GPU filter if: it has deformable conv (torchvision `deform_conv2d`), a window-attention or multi-view reshape to rank 5 or 6, an `unfold` used for patches, or an argmax-indexed gather.

**Headline.** No medium or heavy model passes the filter as shipped. The one medium candidate that passes on architecture is InSPyReNet-Res2Net50 (DUTS-TR), and its checkpoint states no licence. Every BiRefNet release, BEN2, MVANet and PDFNet fails on either deformable conv or 6-D window reshapes. The heavy slot has no clean pick.

**Tags.** VERIFIED (read in a source or card, URL given). INFERRED (derived, reasoning given). Open questions are in 6.7 and 7.5.

### 6.1 Method and budget

- Phone time = MACs × 1.06 ms per GMAC (IS-Net: 170 ms on the owner's phone GPU over 160 GMAC, section 2; INFERRED linear). Attention-heavy models get ×1.5 for memory-bound ops (INFERRED). Expect ±2×. Only the litert-community cards for MODNet, ormbg, DIS-ISNet and U-2-Net report device numbers. They are self-reported (VERIFIED as claims), and the DIS-ISNet GPU time of about 11 ms is implausible for 160 GMAC, so it is not used.
- Budget: heavy ≤ 25× IS-Net FLOPs (≈ 4 TMAC) and ≤ 5 s per photo including passes. Medium target ≈ 1 s (INFERRED).
- Input size counts only if the model was trained at that size (owner rule).
- Metrics: S = S-measure, wF = weighted F, Fmax = max F, M = MAE, HCE = human correction effort (lower is better). Each paper's numbers come from its own protocol.

### 6.2 Published cost (BiRefNet paper, 1024², VERIFIED https://arxiv.org/html/2401.03407v5, Table 7)

| Model | Params | MACs (G) | Phone est. ms (×1.06; ×1.5 if attention) |
|---|---|---|---|
| IS-Net | 44 M | 160 | 170 (measured) |
| BiRefNet Swin-T (lite) | 39 M | 231 | 245–370 (INFERRED) |
| BiRefNet PVTv2-b2 | 35 M | 195 | 207–310 (INFERRED) |
| BiRefNet Swin-B | 101 M | 561 | 590–890 (INFERRED) |
| BiRefNet Swin-L | 215 M | 1143 | 1210–1810 (INFERRED) |
| BiRefNet_HR (2048) | 215 M | ≈ 4600 (×4 of 1024, INFERRED) | 4900–9700 (INFERRED), over the 4 TMAC cap |

### 6.3 Licences (each model's code and weights)

| Model | Code | Weights / training data | Verdict under the owner's rule |
|---|---|---|---|
| BiRefNet family (general, lite, HR, dynamic, portrait, matting) | MIT (HF tag, VERIFIED: https://huggingface.co/ZhengPeng7/BiRefNet) | General set includes DIS5K-TR, DUTS-TR, HRSOD, UHRSD, P3M-10k, TR-humans (VERIFIED, README) | OK |
| BiRefNet-V2 (DIS5K, lite-DIS5K) | MIT (HF tag, VERIFIED: https://huggingface.co/ZhengPeng7/BiRefNet-V2_lite-DIS5K) | DIS5K (non-commercial, accepted) | OK. Backbone is DINOv3, whose licence allows redistribution with conditions (VERIFIED, https://github.com/facebookresearch/dinov3/blob/main/LICENSE.md, "non-exclusive, worldwide, royalty-free … to distribute"). Keep the notice |
| BEN2 Base (PramaLLC) | MIT (HF card, VERIFIED: https://huggingface.co/PramaLLC/BEN2) | DIS5K plus a proprietary 22K set (card). The refiner is in the commercial model, not in the open Base | OK. Base only |
| InSPyReNet (plemeri) | MIT (VERIFIED: https://github.com/plemeri/InSPyReNet/blob/main/LICENSE) | Checkpoints from the model zoo give no licence (VERIFIED, docs/model_zoo.md). Trained on DUTS-TR (VERIFIED) | **Flag.** Code OK. A checkpoint with no licence grants no redistribution right, so ask the authors before re-hosting |
| MVANet | MIT (earlier GitHub API note, not re-checked here) | DIS5K-TR (VERIFIED, earlier README read) | OK on data. Architecture fails (7.1) |
| PDFNet (CVPR 2026) | MIT (VERIFIED: https://github.com/Tennine2077/PDFNet/blob/main/LICENSE) | DIS-TR checkpoint (VERIFIED, README). Needs Swin-B weights (Swin license not checked) and Depth Anything V2 (licence not checked) | Flag: inference depth dependency and backbone licences unchecked |
| RMBG-2.0 (BRIA) | HF licence tag "other" (VERIFIED via HF API). CC BY-NC per the card read in the earlier section (VERIFIED) | Gated: the file, including `birefnet.py`, returns "access restricted" without a login (VERIFIED) | Non-commercial is acceptable under the owner's rule, but the model cannot be inspected or downloaded here. Parked |
| RMBG-1.4 (BRIA) | HF licence tag "other" (VERIFIED, https://huggingface.co/briaai/RMBG-1.4) | IS-Net architecture, 1024 input | Same cost as IS-Net, so not a medium or heavy pick |
| ormbg (schirrmacher) | Apache-2.0 (VERIFIED, HF tag and LiteRT card, https://huggingface.co/litert-community/ormbg-LiteRT) | Training data not stated in the card | OK. IS-Net-class |
| DIS-ISNet LiteRT (litert-community) | Apache-2.0 (VERIFIED, card) | DIS5K (non-commercial, accepted) | OK. IS-Net-class |
| U-2-Net LiteRT (litert-community) | Apache-2.0 (VERIFIED, card) | DUTS-TR (VERIFIED, from the U²-Net card). Input 320 | Not medium: trained at 320 |
| MODNet | Apache-2.0 (VERIFIED, README and card) | Own portrait set (VERIFIED, paper); SPS pretraining for some baselines (VERIFIED, paper), not confirmed for MODNet (INFERRED) | OK |
| FBA Matting | MIT (VERIFIED, https://github.com/MarcoForte/FBA_Matting/blob/master/LICENSE) | Adobe Image Matting Dataset, "noncommercial purposes" (VERIFIED, README) | OK under the owner's rule (non-commercial, redistribution allowed) |
| GCA Matting | MIT (VERIFIED, https://github.com/Yaoyi-Li/GCA-Matting/blob/master/LICENSE) | Adobe data, "noncommercial" (VERIFIED, README) | OK under the owner's rule |
| ViTMatte | MIT (VERIFIED, https://github.com/hustvl/ViTMatte/blob/main/LICENSE) | Composition-1k and Distinctions-646 (VERIFIED, README). Weights licence not stated | Flag: weights licence not stated, data is non-commercial Adobe-derived |
| CascadePSP | MIT (VERIFIED, https://github.com/hkchengrex/CascadePSP/blob/master/LICENSE) | Pretrained model is on Google Drive with no licence (VERIFIED, docs/models.md) | Out of scope (dedicated refiner, section 7 scope) |
| MatteFormer | Code licence Apache-2.0 per a mirror search excerpt, not opened | No weights found in search | Excluded: no weights |

### 6.4 Medium slot

| Rank | Model | Params / MACs | Trained size | Key metrics | GPU / NPU clean? | Evidence | Conversion risk | Phone est. | Over budget? |
|---|---|---|---|---|---|---|---|---|---|
| M1 | **InSPyReNet-Res2Net50, DUTS-TR** (https://github.com/plemeri/InSPyReNet) | Not published (INFERRED: conv-only, so below the SwinB 93 M) | 384 LR, 1024 HR (VERIFIED, paper). The paper does not use Res2Net50 at HR | DUTS-TE Sα .904, Fmax .892, M .035 (VERIFIED, paper backbone table) | **Yes, likely** (INFERRED). Backbone is conv-only (`lib/backbones/Res2Net_v1b.py`). Context module uses 3-D `bmm` and bilinear `interpolate` (`lib/modules/attention_module.py` 78–95, `lib/InSPyReNet.py` 39–41; VERIFIED). BATCH_MATMUL and RESIZE_BILINEAR are in the GPU list | No LiteRT conversion or GPU report found (search, VERIFIED: no InSPyReNet hits on litert-community or qualcomm/ai-hub) | Low–medium: Res2Net splits; the multi-scale pyramid blending stays on the host (INFERRED) | 0.2–0.4 s (INFERRED: 1–2× IS-Net) | No |
| M2 | BiRefNet-V2-lite-DIS5K (https://huggingface.co/ZhengPeng7/BiRefNet-V2_lite-DIS5K) | Small: 70.8 MB safetensors (VERIFIED), so roughly 18 M params if fp32 (INFERRED) | 1024 (VERIFIED, config `ir_size` 1024) | Not extracted from the paper | **No as shipped.** DINOv3-S+ ViT backbone (4-D attention, VERIFIED `bbv2_blocks.py` 224–226). The decoder's SGG window attention reshapes to 6-D (`bbv2_blocks.py` 599–608, VERIFIED) and the inward-reference patch layout uses `unfold` (`bbv2_blocks.py` 37, VERIFIED) | No LiteRT report found | Fails only at the decoder's window reshapes. Rewriting them is the same kind of reshape surgery the owner ruled out | 0.5–1 s (INFERRED) | No |
| M3 | BiRefNet_lite-DCN (litert-community/BiRefNet-Lite, fp32, 184 MB) | 39 M / 231 GMAC (VERIFIED, paper) | 1024 | DIS-VD S .882, wF .830 (VERIFIED, README) | **No.** Default `dec_att = 'ASPPDeformable'` (`BiRefNet config.py:60`, VERIFIED) calls torchvision `deform_conv2d` (`models/modules/deform_conv.py:3,57`, VERIFIED). Swin-T window reshapes are 6-D (`models/backbones/swin_v1.py`, VERIFIED) | The litert-community card (VERIFIED, https://huggingface.co/litert-community/BiRefNet-Lite) gives no delegate result and does not say how DCN was converted. The owner's earlier port failed on the phone. Search results describe a GridSample rewrite of DCN for ONNX/WebGPU (https://huggingface.co/CoderViking/birefnet-lite-onnx, from a search excerpt, not opened). That is the surgery the owner excluded | High | 0.25–0.37 s (INFERRED) | No |

**Not candidates, with reasons.**
- BiRefNet with a PVTv2 or conv backbone: no such checkpoint is released. The ZhengPeng7 model list has only Swin and DINOv3 checkpoints (VERIFIED, HF API). Training one is out of scope.
- BiRefNet-portrait (Swin-L, MIT, 885 MB; VERIFIED): fails for the same DCN and Swin reasons as the general model. Relevant to the people slot in section 4.

**Medium pick, runner-up.**
- **Pick: InSPyReNet-Res2Net50 (DUTS-TR).** Only medium candidate with a conv-only backbone. Conversion has not been tried. Its checkpoint has no stated licence.
- **Runner-up: BiRefNet-V2-lite-DIS5K.** Small and DCN-free. Only its decoder's window reshapes fail the filter, and the owner ruled those rewrites out.

### 6.5 Heavy slot

| Rank | Model | Params / MACs | Trained size | Key metrics | GPU / NPU clean? | Evidence | Conversion risk | Phone est. | Over budget? |
|---|---|---|---|---|---|---|---|---|---|
| H1 | **BEN2 Base** (https://huggingface.co/PramaLLC/BEN2) | ≈ 95 M (INFERRED from 381 MB safetensors) | 1024 (INFERRED) | DIS-VD Fmax .923, S .916, M .031 (VERIFIED, BEN paper Tab. 1) | **No as shipped.** No DCN (no `deform` in `BEN2.py`, VERIFIED). Swin-style backbone (embed 128, window 12) with 6-D `window_partition` (`BEN2.py` 59–70, VERIFIED). Multi-scale attention modules MCLM and MCRM (`BEN2.py` 726–877, VERIFIED) | Official `BEN2_Base.onnx`, 223 MB (VERIFIED, file list). Community int8 ONNX, 131 MB, and int4, 93 MB (VERIFIED, https://huggingface.co/moonbox-dev/BEN2-ONNX). No LiteRT or GPU report found | Window reshapes to 6-D are the only blocker in the source. Decoder InstanceNorm (`BEN2.py` 627) risks fp16 overflow (INFERRED) | 1.2–2.4 s (INFERRED) | No |
| H2 | BiRefNet-V2 (V2-DIS5K, https://huggingface.co/ZhengPeng7/BiRefNet-V2-DIS5K) | 625 MB safetensors (VERIFIED) | 1024 | Not extracted | **No.** Same SGG 6-D window reshapes as M2 | None | Same as M2 | 1.5–3 s (INFERRED) | No |
| H3 | MVANet (https://github.com/qianyu-dlut/mvanet) | ≈ 94 M (BEN paper text) | 1024 | DIS-VD Fmax .913, wF .856 (VERIFIED, BEN Tab. 1) | **No.** Five-view batching with a 6-D `rearrange` (`model/MVANet.py` `image2patches`, VERIFIED). Swin-B backbone. Hard-coded `.cuda()` calls (VERIFIED) | None | High | 1.2–2.4 s (INFERRED) | No |
| H4 | PDFNet-SwinB (https://github.com/Tennine2077/PDFNet) | Not published (≈ Swin-B) | 1024 (INFERRED) | DIS-VD Fmax .915, DIS-TE .915 (from search excerpt of the repo, not opened) | **No.** Swin-B with window 12 (`models/swin_transformer.py`, 6-D, INFERRED). Needs Depth Anything V2 depth (README, VERIFIED) | None | High | Not estimated; over budget likely | Likely no |
| H5 | BiRefNet general, Swin-L (https://huggingface.co/ZhengPeng7/BiRefNet) | 215 M / 1143 GMAC (VERIFIED) | 1024 | DIS-VD S .911, wF .875, HCE 1069 (VERIFIED, README) | **No.** DCN plus Swin 6-D (7.3) | Same as M3 | High | 1.2–2.4 s (INFERRED) | No |
| H6 | BiRefNet_HR (2048) | ≈ 4.6 TMAC (INFERRED) | 2048 (VERIFIED, README) | DIS-VD S .927, HCE 881 (VERIFIED, README) | **No.** DCN and Swin-L at 2048 | None | Highest | 4.9–9.7 s (INFERRED) | **Yes**: over the 4 TMAC cap and the 5 s budget |

**Other heavy candidates, checked and excluded.**
- SAM 3 and DiffDIS: over budget and not promptless (section 6, unchanged).
- RMBG-2.0: BiRefNet architecture. Its ONNX export exists (VERIFIED, HF file list), but the code is gated, so the architecture cannot be read here. Parked (6.3).

**Heavy pick: none passes.** The least-bad candidate is **BEN2 Base**. It has no DCN and only window reshapes block it, and it has an official ONNX export. Its runner-up is **BiRefNet-V2 (V2-DIS5K)**, which has the same window-reshape blocker and the same licence. Accepting a window-reshape rewrite would be an owner decision (open question 1).

### 6.6 Risks

- **Surgery.** Every heavy candidate needs either a window-reshape rewrite or a DCN replacement, and the owner excluded both. Without an owner exception the heavy slot stays empty.
- **Licence.** The InSPyReNet checkpoint has no stated licence. PDFNet's Swin-B and Depth Anything V2 dependencies are unchecked.
- **Phone times** are estimates from MACs. No candidate has been measured on a device.

### 6.7 Corrections to earlier sections of this doc

- BEN2 was marked BLOCKED for DIS5K. Under the owner's rule it is MIT and open, so it is only blocked by architecture now.
- InSPyReNet was marked as unknown on DUTS. DUTS is acceptable under the owner's rule. The checkpoint still has no stated licence.
- The earlier "BiRefNet Lite port failed on the phone" note stands. `litert-community/BiRefNet-Lite` uses the same architecture, so it inherits the DCN problem (INFERRED).
- RMBG-2.0 was excluded as non-commercial. Non-commercial is now acceptable, but the model is gated here.

## 7. Edge refinement passes (2026-12-07, revised)

**Scope (owner, 2026-12-07).** The passes reuse the app's three segmentation models: IS-Net (fast), the medium pick and the heavy pick. There is no separate refiner model. Dedicated refiners (CascadePSP, SegRefiner and the like) are out of scope. A matting model is an optional add-on the user can install. The three-model picks are the main deliverable, and matting is secondary.

**Headline.** Passes 2 and 3 can be built from the chosen models alone. Pass 2 re-runs the chosen model on a crop around the subject, which gains resolution only where the subject is small in the frame. Pass 3 runs IS-Net on native-resolution tiles along the edge band. The only matting candidate with real device evidence is MODNet, and it is portrait-only.

### 7.1 The passes

**Pass 1.** The chosen model on the full frame at its trained size (1024). Upsample the probability map to full resolution (bilinear, on logits, INFERRED).

**Pass 2 (subject crop re-run).** Take the subject bounding box from pass 1, add a margin of 10 % of the box on each side, and resize that crop to 1024. The model sees the subject at a larger scale.
- Resolution gain over pass 1: L / (1.2 × b), where L is the long edge and b the subject's long side. Subject 60 % of the long edge gives 1.4×. Subject 30 % gives 2.8×. A 12 MP photo (L = 4000 px) with the subject at 2400 px gains about 1.4×.
- Distribution (INFERRED): DIS5K-style training images have the object filling much of the frame. A crop whose subject fills the 1024 input is closer to that distribution than the full frame.
- Pass 2 uses the crop prediction only inside the band, and only where the crop is at least 16 px from its own border. Outside that interior, keep pass 1.

**Pass 3 (edge-band tiles at native resolution).** Tile 1024 × 1024 at native resolution (no downscale), stride 768 (overlap 256), placed along the band. IS-Net runs on each tile.
- Count (INFERRED): tiles ≈ perimeter / 768. Subject perimeter (INFERRED from earlier estimates, not measured): 8k–20k px at 12 MP and 16k–40k px at 50 MP (2× linear), giving 11–26 and 21–53 tiles.
- Context rule (INFERRED): a tile must show at least 256 px on each side of the band. Use the tile's central band only.
- Efficiency (INFERRED): a 62 px-wide band uses about 5 % of a 1024 tile, so most of the compute is spent on interior pixels. Tiles are the main cost.

**Merge.**
- Pass 2: replace pass 1 inside the band with the crop's prediction, weighted by a linear ramp at the crop border.
- Pass 3: average the tile logits inside the band, weighted by a linear ramp at each tile border. Outside the band, keep pass 2 (or pass 1).

**Band width** (INFERRED, to calibrate on the 30-photo set): r = round(8 × L / 1024) px. About 31 px at 12 MP and 64 px at 50 MP.

**Which model runs each pass.**

| Option | Pass 2 | Pass 3 | Trade-off |
|---|---|---|---|
| A (recommended) | Chosen medium or heavy model on the crop | IS-Net tiles | IS-Net is always loaded in the fast tier, so pass 3 adds no model load. Two model types, but the crop is the only extra run for medium or heavy |
| B | Chosen model on tiles too | Same | One model, but tiles multiply the medium or heavy cost (×11–53) |
| C | IS-Net only | IS-Net only | Cheapest. Gains only from the tiles |

**Phone time estimate** (INFERRED from section 6.1 and section 2; no device runs):

| Photo (perimeter 8k–20k px at 12 MP, 16k–40k px at 50 MP) | Pass 2 (medium, 1 run) | Pass 3 (IS-Net tiles, 170 ms each) | Total, uncapped | Total, capped at 12 tiles |
|---|---|---|---|---|
| 12 MP (4000 px) | 0.2–0.4 s | 11–26 tiles → 1.9–4.4 s | 2.1–4.8 s | 2.2–2.5 s |
| 50 MP (8176 px) | 0.2–0.4 s | 21–53 tiles → 3.6–9 s | 3.8–9.4 s | 2.2–2.5 s |

The uncapped 50 MP case goes over the 5 s budget. A cap of 12 tiles, chosen by band uncertainty, keeps it under budget. Pass 2 with a heavy model (1.2–2.4 s) adds at least that much.

### 7.2 Matting add-on (optional, secondary)

Filter as in section 6, plus cost per 512² crop.

| Rank | Model | Params / FLOPs | Trained size | Key metrics | GPU / NPU clean? | Evidence | Conversion risk | Cost per 512² crop | Licence |
|---|---|---|---|---|---|---|---|---|---|
| P1 | **MODNet**, portrait only (https://github.com/ZHKKKe/MODNet) | 6.5 M (section 4) | 512 | Not measured here. Paper reports PPM-100 and Adobe results (VERIFIED, https://arxiv.org/pdf/2011.11961) | **Yes, with two source patches.** litert-community card reports 0 tensors of rank above 4 and 0 banned ops after the patches, 551/551 nodes on the GPU delegate (VERIFIED, card) | Card, self-reported, Pixel 8a (Tensor G3, Mali). CompiledModel GPU ~79 ms, TFLite benchmark GPU 59.6 ms, CPU 418.9 ms (VERIFIED, card; https://huggingface.co/litert-community/MODNet-LiteRT). Patches: SE Linear → 1×1 conv; fp16-safe InstanceNorm (MODNet InstanceNorm overflows on Mali fp16). Card reports device corr 0.99994 (self-reported) | Medium: the patches are re-authoring of two blocks, not a standard conversion (owner decision) | 59–79 ms (self-reported) | Apache-2.0 weights (VERIFIED) |
| P2 | FBA Matting, general subjects (https://github.com/MarcoForte/FBA_Matting) | ResNet-50 family (INFERRED) | Not stated (trained on Adobe data, 512 crops INFERRED) | Composition-1k SAD 26.4, MSE 5.4 (VERIFIED, README) | **Likely yes** (INFERRED). Convs are weight-standardised (`networks/layers_WS.py`), and GroupNorm sits in `resnet_GN_WS.py`. No 5-D or 6-D reshape or gather found in `networks/models.py` (VERIFIED, grep) | None. No LiteRT or GPU report found | Medium: GroupNorm plus weight standardisation may decompose into rank-5 reshapes at conversion (INFERRED) | Not estimated | MIT code, Adobe non-commercial weights (VERIFIED) |
| — | ViTMatte-S / B (https://github.com/hustvl/ViTMatte) | ViT-S ≈ 25 M (INFERRED) | Composition-1k and Distinctions-646 | Composition-1k SAD 21.46 (S) / 20.33 (B) (VERIFIED, README) | **No.** Window partition to 6-D (`modeling/backbone/utils.py:35`, VERIFIED). 5-D attention reshape (`vit.py:79`, VERIFIED) | None | High | ~75 ms (S), ~250 ms (B) (INFERRED from GMACs) | MIT code, weights licence not stated |
| — | GCA Matting (https://github.com/Yaoyi-Li/GCA-Matting) | Not stated | Adobe data | Not extracted | **No.** Contextual attention uses `x.unfold(2,k,s).unfold(3,k,s)`, which gives 6-D patches (`networks/ops.py:233`, VERIFIED). The argmax index (`ops.py:192`, VERIFIED) feeds a data-dependent gather | None | High | Not estimated | MIT code, Adobe non-commercial weights |
| — | BiRefNet-matting, BiRefNet_HR-matting | 215 M (INFERRED) | 1024 and 2048 | Not extracted | **No.** DCN (section 6.4) | None | High | Over budget at 2048 | MIT |
| — | BEN2 refiner | Part of BEN2 | 1024 | BEN2 Base+Refiner Fβω .896 (VERIFIED, BEN paper) | **No.** No refiner ONNX is listed on the HF repo (VERIFIED, file list). The Base shares the 6-D window problem (H1) | None | High | Not estimated | MIT Base card; refiner in the commercial model |
| — | MatteFormer | Not stated | Not stated | Not checked | Not checked | Excluded: no weights found | — | — | Code licence Apache-2.0 per a mirror excerpt (search only) |

**Matting picks.** Pick: **MODNet** for portrait subjects only. It has device evidence and a passing graph after two patches. Runner-up: **FBA Matting** for general subjects. It is the only general matting candidate that passes on architecture, but it has no device evidence, and its weights are non-commercial Adobe data, which the owner's rule accepts.

### 7.3 Costs for the matting add-on

For a 512² crop, the MODNet card gives 59–79 ms per crop on the Pixel 8a GPU (self-reported). A 12 MP photo with 20–40 crops takes 1.2–3.2 s, and a 50 MP photo with 50–110 crops takes 3–8.7 s. The matting pass should run under the same cap as pass 3.

### 7.4 Recommendations, passes 2 and 3

- **Pass 2: crop re-run with the chosen medium or heavy model** (option A). Gain is 1.4× at a subject that fills 60 % of the frame, and the extra run costs 0.2–0.4 s for the medium pick.
- **Pass 3: IS-Net tiles on the band at native resolution**, capped at 12 tiles, with linear ramps for merging. This is the only pass that adds real edge detail at 12 MP and 50 MP, and it reuses the fast model.
- **Optional matting add-on:** MODNet for portraits (pick), FBA for general subjects (runner-up), each applied to the band.

### 7.5 Open questions for the owner

1. **Heavy slot.** No heavy candidate passes as shipped. Accept a 6-D window-reshape rewrite for BEN2 Base (the least-bad option), or leave the heavy slot empty until a conv-clean model appears?
2. **InSPyReNet checkpoint licence.** No licence is stated. Ask the authors for an explicit grant before re-hosting?
3. **Pass 2 target.** Crop re-run with the chosen model, or IS-Net only for pass 2 to save time?
4. **MODNet patches.** Two source patches to the model. Accept them for the portrait add-on?
5. **RMBG-2.0 access.** It is gated. If you have access, I can read its `birefnet.py` for DCN. This would decide whether it is a heavy candidate.
6. **Phone measurements.** The medium pick and the crop-run cost need a device run before any pick is final.
7. **Tap-to-select (SAM 2 or 3):** unchanged from the earlier revision. It is a new workflow and needs your approval first.

## 8. BEN2 Base as LiteRT files (2026-12-07)

The owner accepted the window-reshape rewrite (6.7, question 1). BEN2 Base now converts to GPU-clean `.tflite` files with the same masks as the PyTorch original. Script: `models/export/ben2_litert.py` (pinned setup and sha256s in its header). Files are on the prerelease [`models-ben2-litert-1`](https://github.com/bitmvk/prism/releases/tag/models-ben2-litert-1).

**What was rewritten.** `BEN2.py` @ `e48a207` has ops the GPU delegate rejects. The script's `Ben2Lite` runs the same weights through the same arithmetic, with no tensor above 4-D:
- Swin `window_partition` / `window_reverse` (6-D): reshape to `(B·nh, ws, nw, ws·C)`, swap axes 1 and 2, reshape to `(B·nW, ws², C)`.
- The 5-D qkv split and the 5-D attention-mask add: split on channels, transpose per q/k/v; the mask is a constant `(1, nW, 1, N²)` added to scores reshaped to `(B, nW, nH, N²)`.
- Relative position bias (a gather): computed once at build time as a constant.
- `torch.roll`: two slices and a concat per axis.
- Decoder einops rearranges (`image2patches`, `patches2image`, MCLM quadrants, 6-D): slices and concats.
- `nn.MultiheadAttention` (1 head): explicit projections and softmax. `adaptive_avg_pool2d`: `avg_pool2d` (sizes always divide). Sine position embeddings: constants.
- InstanceNorm and LayerNorm: explicit mean, variance and rsqrt, on `x / 32` with `eps / 32²`. Same value in exact arithmetic. Without it the squared deviations overflow fp16 (largest |x − mean| is 2954, in `upsample1`).
- MCRM's nearest 2× downsample: a stride-2 slice. litert-torch lowers nearest resizes with half-pixel centres, which would pick the odd pixels instead of PyTorch's even ones.

**Files** (float32 I/O: input `image` `[1,3,1024,1024]` NCHW RGB, `x/255` then ImageNet mean/std; output `mask` `[1,1,1024,1024]`, already sigmoid, min-max normalise it as BEN2 does)

| File | Bytes | sha256 | GPU-clean (`litert_gpu_ops.py`) |
|---|---|---|---|
| `ben2-fp32.tflite` | 421,851,776 | `cc3ea5298fb3edebcfbfc7560518ebb9a16f7962f211f584b5feff0f7df3b923` | yes, 0 of 2612 ops on the CPU |
| `ben2-fp16.tflite` | 234,374,600 | `542450b751c9fb9ebc1f60ce969919ecfdbaadeeb2911e9e488baef1b59ec852` | yes, 0 of 2828 |
| `ben2-fp16-mt6991.tflite` | 223,470,868 | `9efe9348f8965072a69c72dbe70826afae997eec7274a2e19cc9d828f03b22a8` | (NPU file) 17 NPU partitions, 16 ops on the CPU |
| `ben2-a16w8.tflite` (not hosted) | 121,328,856 | `ce4ae36104b2448442426218d45d7f6f0fa9b4b60540cfe499bb03371b7fce0e` | yes, 0 of 2872 |

**Accuracy and desktop time.** 30 COCO photos (section 3's set), IoU at 0.5 and mean absolute difference (MAD) after min-max normalisation, against `BEN2.py` in PyTorch fp32. Times are the median per run on an idle machine (AMD Ryzen AI 7 350, 8 cores / 16 threads; Radeon 860M iGPU).

| File | Where | Photos | Mean IoU | Worst IoU | MAD | Worst MAD | s/run |
|---|---|---|---|---|---|---|---|
| PyTorch `BEN2.py` | CPU, 8 threads | 30 | (reference) | | | | 9.06 |
| `BEN2_Base.onnx` (official) | CPU, 8 threads | 30 | 0.9929 | 0.9537 | 0.0032 | 0.0203 | 7.52 |
| `ben2-fp32.tflite` | CPU, 8 threads | 30 | 1.0000 | 0.9997 | 0.00001 | 0.00005 | 14.96 |
| `ben2-fp16.tflite` | CPU, 8 threads | 30 | 0.9999 | 0.9992 | 0.00004 | 0.0002 | 14.94 |
| `ben2-fp32.tflite` | GPU (WebGPU) | 30 | 0.9950 | 0.9456 | 0.0016 | 0.0068 | 1.45 |
| `ben2-fp16.tflite` | GPU (WebGPU) | 30 | 0.9962 | 0.9707 | 0.0015 | 0.0051 | 1.44 |
| `ben2-a16w8.tflite` | CPU, 8 threads | 3 | 0.311 | 0.069 | 0.335 | 0.437 | 751 |

- The LiteRT CPU files match PyTorch. The fp16 file computes in fp32 on the CPU, so the GPU rows are the fp16-arithmetic check.
- The GPU rows come from LiteRT's desktop WebGPU accelerator (`eval --gpu`, GPU only, no CPU fallback). Both files report "fully accelerated". The worst photo on the GPU is the same one for both files (`000000076547`). It is not the phone's OpenCL delegate, so the times don't predict the phone.
- The official ONNX is not the same as `BEN2.py`: worst IoU 0.954. Note that upstream's `onnx_run.py` feeds it unnormalised 0..1 input, while `BEN2.py` normalises with ImageNet mean/std. The ONNX has no normalisation inside, so the eval feeds it the normalised input.

**a16w8 (int16 activations, int8 weights) does not work.**
- Calibration did not fit in memory at first. ai-edge-quantizer's default mode keeps every intermediate tensor, about 55 GB per 1024² run. Its profiler-based mode tracks min/max during the run instead: 32 photos took about 10 minutes and about 5 GB.
- The first file crashed: an int16 RSQRT got 0. A norm's variance tensor spans near-dead channels (variance ≈ eps) up to the largest, so the int16 scale rounds the small ones to 0. RSQRT now stays float.
- The file then runs, but the masks are wrong (IoU 0.31 on 3 photos). Keeping MEAN and SUB float as well (the whole norm except the MULs) did not help (IoU 0.26 on the bench photo). The cause is not found. It takes 12 minutes per run on the CPU, which makes bisection slow.

**NPU (MT6991, AOT).** `ben2-fp16.tflite` compiled with `litert_aot_mediatek.sh` (NeuroPilot v8 host SDK). The NPU computes float in fp16 (section 5). The partitioner left 16 of 2828 ops on the CPU, giving 17 NPU partitions:
- 12 FULLY_CONNECTED: all four Linears of both stage-0 Swin blocks (rows 605×144 = 87,120 and 5×16,384 = 81,920), and MCRM `linear3`/`linear4` at the top decoder level (4×16,384 = 65,536 rows). Every FC that was accepted has fewer rows, so the limit looks like 65,536 rows (INFERRED from shapes, the log only says "EDPA: unsupported operation").
- 4 STRIDED_SLICE: MCRM's stride-2 downsample.

**Bench cases** (`models/bench.json`, model "BEN2"): desktop reference `bench.ben2-onnx`; phone reference `bench.ben2-fp16` (CPU), also run on the GPU and the NPU (on-device compile); `bench.ben2-fp16-mt6991` on the NPU. fp32 is left out: it adds 422 MB, and fp16 matches it on the CPU. The phone download is 458 MB.

**Open problems**
1. **Phone numbers.** No phone run yet. The GPU time and the fp16 GPU accuracy on the phone are the main unknowns.
2. **One NPU partition.** Both NPU blockers can be removed without changing outputs: split each big FC into row chunks under 65,536, and do the stride-2 slice as reshape plus plain slice. Worth doing only if the phone's NPU row looks promising.
3. **a16w8 accuracy.** Unknown cause. Next step would be per-layer comparison against fp32 on one photo.
4. **Size.** 234 MB for fp16 on the phone.

## 9. FBA Matting as LiteRT tile files (2026-12-07)

FBA Matting (https://github.com/MarcoForte/FBA_Matting @ `8dd100d`, MIT code; weights trained on Adobe data, research-only, accepted by the owner) refines the coarse mask's edge. It takes the photo and a trimap (sure foreground, sure background, unknown band) and predicts alpha and the foreground colour in the band, at full resolution. Script: `models/export/fba_litert.py` (pinned sources and sha256s in its header). Files: prerelease [`models-fba-litert-1`](https://github.com/bitmvk/prism/releases/tag/models-fba-litert-1). Coarse masks here come from IS-Net (owner's choice: faster, and close to BEN2 on simple scenes).

### 9.1 Pipeline

1. **Coarse mask.** One IS-Net (or BEN2) run at 1024 × 1024, as today, scaled to the photo (bilinear).
2. **Trimap** (the owner's CPU-trial recipe), at full resolution, with `m` the mask in 0..1 and `r = round(16 × long edge / 2000)`:
   - `hard = m ≥ 0.5`, `unsure = 0.02 < m < 0.98`;
   - `jump` = pixels where a 3 × 3 dilate of `hard` differs from a 3 × 3 erode;
   - `unknown = dilate(jump | (unsure & ~hard), ellipse of radius r)`;
   - `fg = hard & ~unknown`, `bg = ~hard & ~unknown`.
3. **Distance maps.** Exact Euclidean distance transform over the **whole photo**: channel 0 = distance to the nearest `bg` pixel, channel 1 = distance to the nearest `fg` pixel (0 on them). Computing it per tile instead would change values near the tile edges.
4. **Tiles.** Fixed T × T tiles (T = 512 or 1024) on a grid per axis: first tile at 0, last at `L − T`, spacing at most `T − 2m` (`tile_grid`). Only tiles holding unknown pixels run. A photo side shorter than T is edge-padded to T (bottom and right).
5. **Run** each tile: inputs `image` and `dist` crops, output `matte` (alpha + F).
6. **Blend.** Per tile, a separable weight: 0 on the outer m/2 px of each side (pure context), a linear ramp over the next m/2 px, 1 inside. Sides on the photo border are not ramped. Output = Σ weight × matte / Σ weight. Pixels no tile covers are outside the band: alpha 0 or 1 from the trimap, F = photo.

Margins: m = 64 at T = 512, m = 128 at T = 1024 (9.3).

### 9.2 The graph

**I/O** (float32, NCHW): input `image` `[1,3,T,T]` RGB 0..1; input `dist` `[1,2,T,T]` pixels; output `matte` `[1,4,T,T]` = alpha, then foreground RGB 0..1. FBA's background colour output is dropped (nothing uses it).

**In the graph** (the app supplies only the crops):
- the two-channel trimap: `clamp(1 − dist, 0, 1)`, which is 1 exactly where dist = 0 (EDT values are 0 or ≥ 1);
- `trimap_transform`: six Gaussians `exp(−d² / 2σ²)` with σ = 6.4, 25.6, 51.2 px (FBA's L = 320), bg channels then fg; d clamped at 512 (the value is 0 there anyway) so fp16 stays finite;
- ImageNet normalisation;
- weight standardisation: `layers_WS.Conv2d` standardises its weights in place on `.eval()`. The export copies them after that, so the files hold standardised weights and no standardisation op;
- FBA's demo post-step: alpha 0 / 1 and F = image on sure pixels.

**What can't go in the graph: the distance transform.** `trimap_transform` needs exact Euclidean distances up to ~150 px (3σ). An exact EDT has no LiteRT form: it is a min-plus (morphological) convolution, which in standard ops means ~150 iterated erosions per axis. The app computes it once per photo on the CPU: Felzenszwalb's separable EDT is linear time, a few tens of ms at 12 MP (INFERRED).

**Rewrites** (`FbaLite`, same weights, same arithmetic; matches the original to 2e-5 in fp32, `check`):
- **GroupNorm and fp16.** Before each GroupNorm, conv outputs reach ~37,000 and |x − mean| reaches 37,383 (`decoder.conv_up1.1`). The squared deviations overflow fp16 (65,504) in 15 of 61 norms (`ranges`). GroupNorm ignores input scale, so the conv before each affected norm has its weights and bias divided by 2^shift and the norm's eps by 4^shift (`GN_SHIFT`, measured on 35 photos, keeps |x − mean| ≤ 64 after the fold). It is exact in real arithmetic, and the conv outputs shrink too. BEN2's single input rescale (section 8) would underflow the quiet norms here.
- **GroupNorm layout.** Statistics in NHWC: mean over H, then the small `(1, W, 32, C/32)` view, expanded back to channels with a concat. The first NCHW form `(1, 32, C/32·H, W)` added 119 TRANSPOSEs. An NHWC `(1, H·W, 32, C/32)` form exceeds the NPU's 65,535 axis limit at 256 × 256 (`1 × 65536 × 32 × 2`). Expanding the groups with `× ones` converts to BROADCAST_TO, which neither the GPU nor the NPU takes. The final form made the 512 tile 20 % faster on the desktop GPU (0.19 → 0.15 s).
- **clamp(x, 0, 1)** lowers to RELU_0_TO_1, which the GPU delegate in ai-edge-litert 2.3.0 rejects ("Not supported op"), though LiteRT main parses it. It is written as `1 − relu(1 − relu(x))`. `litert_gpu_ops.py` no longer lists RELU_0_TO_1.
- **PPM adaptive pools** (1, 2, 3, 6 bins on the 1/8 grid; 3 and 6 don't divide 64 or 128): per-axis slices and means, exact for any size.
- **Max pool** without indices: FBA returns them but never uses them (its MaxUnpool is dead code).
- **fba_fusion**: the B update uses the new, unclamped F, as upstream does.

**Op coverage.** Every file has 0 ops left on the CPU by `litert_gpu_ops.py` (fp32 1255 ops, fp16 1319, a16w8 1626), no tensor above 4-D, and 3 TRANSPOSEs. The fp32 and fp16 files at both sizes report "fully accelerated" on the desktop GPU (WebGPU, GPU only). a16w8 does not run on the GPU: the delegate has no int16 tensors (RESIZE_BILINEAR, scalar constants), so 1612 of 1626 ops would fall to the CPU. It is an NPU-only file.

### 9.3 Tile size, margin and seams

FBA's receptive field is the whole tile: dilated ResNet-50 at stride 8 plus the PPM's global pool. A tile can't match a whole-photo run exactly, so the question is how far it drifts. PyTorch fp32, tiled as in 9.1 against the original on the whole photo (edge-padded to a multiple of 8), alpha in the unknown band (`refs`). MAD = mean |Δα| over band pixels, SAD = Σ |Δα| / 1000.

| Photos | Tile | Margin | Tiles per photo (mean) | Mean MAD | Worst MAD (photo) | Mean SAD | Worst SAD |
|---|---|---|---|---|---|---|---|
| 5 hard, 2000 px | 512 | 32 | 15.6 | 0.0162 | 0.0278 (girl-dog) | 5.25 | 8.50 |
| 5 hard | 512 | 64 | 18.4 | 0.0162 | 0.0283 (girl-dog) | 5.26 | 8.68 |
| 5 hard | 512 | 128 | 33.0 | 0.0144 | 0.0245 (girl-dog) | 4.67 | 7.50 |
| 5 hard | 1024 | 64 | 6 | 0.0096 | 0.0153 (girl-dog) | 3.15 | 5.33 |
| 5 hard | 1024 | 128 | 6 | 0.0099 | 0.0158 (girl-dog) | 3.25 | 5.54 |
| 5 hard | 1024 | 256 | 6 | 0.0102 | 0.0156 (girl-dog) | 3.36 | 5.85 |
| 30 COCO, ~640 × 480 | 512 | 64 | 2.1 | 0.0175 | 0.0606 | 1.36 | 6.95 |
| 30 COCO | 1024 (padded) | 128 | 1 | 0.0536 | 0.2273 | 4.09 | 21.20 |

- **No seams.** The difference map (girl-dog, 512) shows no tile-shaped lines. The differences follow the outline in hard content: backlit hair, feet in grass. Larger margins barely help (doubling the tiles at 512 gains 0.002), so the drift comes from global context, not tile borders.
- **Scale.** FBA changes the coarse mask by MAD 0.04–0.11 in the band (hard photos). Tiling moves it by 0.010 (1024) or 0.016 (512). Band pixels moving by more than 0.1: 0.3–2.0 % (1024) and 0.7–4.3 % (512) on four hard photos; girl-dog is the worst at 4.6 % / 7.2 %.
- **Never pad far.** A single 1024 tile around a 640 × 480 photo (edge padding fills 60 % of it) gives MAD 0.054, worst 0.23. The tile must not be larger than the photo: use 512 when a side is under 1024.
- **Band size.** At 2000 px the band is 10–14 % of the photo (265k–410k px, mean 332k). With 1024 tiles, that is all 6 tiles of the 2 × 3 grid. With 512 tiles, 17–20 of 20.

Decision for now: ship both sizes. 1024 is closer to a whole-photo run. 512 is cheaper per run, fits small photos and skips more at 12 MP and above (open question 2).

### 9.4 Files

| File | Bytes | sha256 |
|---|---|---|
| `fba-512-fp32.tflite` | 139,034,476 | `25e8fd181ad032d08e7d9eadcd49061e2d12e4e9d7a8cee8b4a17ce024da76a6` |
| `fba-512-fp16.tflite` | 69,761,456 | `ef78d6e20039f473e9d014c3a9bd71d315726089c93fb8e67d2ee38a2f8bcf1a` |
| `fba-512-a16w8.tflite` (unverified) | 36,008,208 | `970f023a668b11287a9422435b47c90e825aaa2ae54bd4d5b295ed3a52afb86a` |
| `fba-1024-fp32.tflite` | 139,034,524 | `0ed8908f00d371a1c5480a4448bfab0a57f4813d5f27dcf36cb3ecc0d6d237c4` |
| `fba-1024-fp16.tflite` | 69,761,504 | `42675c11f3bb122dd76368ec22b4ef2c03739036c25ce4fff2094341f66c2e23` |

fp32 and fp16 are the same size at both tile sizes, because only the fixed input shape differs. No a16w8 at 1024 until the 512 file is checked on the phone.

### 9.5 Accuracy of the files

Each file tiled as in 9.1, alpha in the unknown band. "vs tiled" = against PyTorch (the rewrite, fp32) on the same tiles: the conversion error. "vs whole" = against the original on the whole photo: conversion plus tiling.

| File | Where | Photos | MAD vs tiled | Worst | SAD vs tiled | Worst | MAD vs whole | Worst | SAD vs whole | Worst |
|---|---|---|---|---|---|---|---|---|---|---|
| `fba-512-fp32` | CPU | 5 hard | 0.00000 | 0.00000 | 0.000 | 0.000 | 0.0162 | 0.0283 | 5.26 | 8.68 |
| `fba-512-fp16` | CPU | 5 hard | 0.00028 | 0.00040 | 0.091 | 0.156 | 0.0163 | 0.0284 | 5.27 | 8.69 |
| `fba-1024-fp32` | CPU | 5 hard | 0.00000 | 0.00000 | 0.000 | 0.000 | 0.0099 | 0.0158 | 3.25 | 5.54 |
| `fba-1024-fp16` | CPU | 5 hard | 0.00028 | 0.00040 | 0.090 | 0.151 | 0.0100 | 0.0159 | 3.27 | 5.59 |
| `fba-512-fp32` | GPU | 5 hard | 0.00109 | 0.00143 | 0.355 | 0.575 | 0.0163 | 0.0283 | 5.30 | 8.67 |
| `fba-512-fp16` | GPU | 5 hard | 0.00110 | 0.00143 | 0.356 | 0.573 | 0.0163 | 0.0283 | 5.29 | 8.67 |
| `fba-1024-fp32` | GPU | 5 hard | 0.00103 | 0.00134 | 0.333 | 0.534 | 0.0101 | 0.0159 | 3.30 | 5.70 |
| `fba-1024-fp16` | GPU | 5 hard | 0.00103 | 0.00134 | 0.331 | 0.538 | 0.0101 | 0.0159 | 3.31 | 5.70 |
| `fba-512-fp32` | CPU | 30 COCO | 0.00000 | 0.00000 | 0.000 | 0.000 | 0.0175 | 0.0606 | 1.36 | 6.95 |
| `fba-512-fp16` | CPU | 30 COCO | 0.00041 | 0.00133 | 0.028 | 0.137 | 0.0175 | 0.0606 | 1.36 | 6.85 |
| `fba-1024-fp16` | CPU | 30 COCO | 0.00041 | 0.00075 | 0.028 | 0.123 | 0.0535 | 0.2270 | 4.08 | 21.17 |
| `fba-512-fp32` | GPU | 30 COCO | 0.00212 | 0.00504 | 0.139 | 0.681 | 0.0178 | 0.0608 | 1.38 | 6.83 |
| `fba-512-fp16` | GPU | 30 COCO | 0.00210 | 0.00560 | 0.137 | 0.686 | 0.0179 | 0.0605 | 1.38 | 6.86 |
| `fba-1024-fp16` | GPU | 30 COCO | 0.00249 | 0.00738 | 0.170 | 1.021 | 0.0537 | 0.2230 | 4.10 | 21.73 |

- CPU = LiteRT interpreter, 8 threads; GPU = desktop WebGPU accelerator (not the phone's OpenCL delegate). The fp16 file computes in fp32 on the CPU, so its CPU error is weight rounding only. On the GPU, fp32 and fp16 files give the same error, so the GPU computes in reduced precision either way.
- The conversion error (≤ 0.0074 MAD, ≤ 1.0 SAD on the GPU) is 5–10 times smaller than the tiling drift, and 20–50 times smaller than what FBA changes. The fp16 arithmetic, with the GroupNorm fold, is safe on this GPU. The phone's GPU is the open check.
- 1024 on COCO is the padding case of 9.3, not a conversion problem.
- **a16w8** is unverified. Calibration: profiler-based (`ben2_litert.py`'s mode), 16 COCO calibration photos, first band tile each; RSQRT and SUB stay float (an int16 SUB in the fusion fails to prepare: `sub.cc input1_shift <= 0`). The quantizer warned of a 0/0 in a per-channel weight scale (a zero channel). On this CPU the int16 kernels run single-threaded: no tile finished in 30 minutes. The owner tests it on the phone instead.

Side-by-side PNGs (coarse IS-Net mask | FBA alpha from `fba-1024-fp16` on the GPU | cut-out on a checkerboard), not committed (CC BY-SA photos): `~/.cache/prism-fba/out/{samoyed,dandelion,bmx,tit,girl-dog}-side-by-side.png`.

### 9.6 Time (desktop)

Median per tile, idle machine (AMD Ryzen AI 7 350; Radeon 860M iGPU). Per-photo figures use the hard photos' mean tile count (18.4 at 512, 6 at 1024; band 332k px at 2000 px).

| | CPU, 8 threads | GPU (WebGPU) |
|---|---|---|
| 512 tile | 0.95 s | 0.15 s |
| 1024 tile | 3.84 s | 0.65 s |
| 2000 px photo, 512 tiles | ~17.5 s | ~2.8 s |
| 2000 px photo, 1024 tiles | ~23 s | ~3.9 s |
| PyTorch, whole 2000 px photo (8 threads) | 10.5–13.1 s | |

- A 1024 tile costs 4.0–4.3 × a 512 tile. At 2000 px, 512 tiles are slightly cheaper overall, because 1024 runs every tile of the grid.
- Larger photos (INFERRED): the band grows with the outline, roughly linearly in the long edge, so tile counts grow about 2× from 2000 px to 4000 px (12 MP), and about 4× at 8000 px.
- The phone's time is the main unknown. Desktop GPU to phone GPU ratios from earlier sections don't transfer.

### 9.7 NPU (MT6991)

The owner chose on-device compile (JIT): the app gives the NPU `fba-T-fp16.tflite` (or `fba-512-a16w8`), and LiteRT compiles it at load. That is once per session, and all tiles reuse it. No AOT files are hosted. A host AOT compile of both fp16 files (`litert_aot_mediatek.sh`, NeuroPilot v8 host SDK, the same partitioner as JIT) placed **1318 of 1319 ops on the NPU, in 2 partitions**. The one op left over is a MEAN whose kept dimension the converter dropped, giving rank-3 output `[1, 128, 64]` (op 47, the first GroupNorm at 128 × 128 × 64, INFERRED from its shape): "Unlegalized op". Its round trip moves a 2 MB tensor. The first rewrite also hit the MDLA's per-axis limit of 65,535 (`1 × 65536 × 32 × 2`), now avoided (9.2). The NPU computes float in fp16 (section 5), and the GroupNorm fold covers that. For IS-Net, the phone's JIT compile took 3.5 s at load (section 5). FBA's graph is larger, and its compile time is unmeasured.

### 9.8 What the app needs (bench and integration)

Prism's bench runner feeds single-input subject models, so FBA has no `bench.json` case yet. To run it, the app needs:
1. A second input tensor, and a 4-channel output.
2. The coarse mask at photo size, the trimap recipe (9.1 step 2) and an exact EDT over the whole photo (two channels, float32).
3. The tile grid, crops (edge-padding sides shorter than T) and the blend (9.1 steps 4–6). The script's `tile_grid`, `tiles`, `ramp`, `run_tiled` and `finish` are the reference.
4. Composition: alpha in the band from the blend, 0 / 1 outside it. The cut-out uses F (foreground colour, decontaminated from the background) instead of the photo's colour in the band. Prism's mask today has no colour channel, so using F is a new decision.
5. A bench case to time it: one photo, fixed trimap, report tiles and total time per backend (CPU, GPU, NPU JIT), plus alpha MAD in the band against the fp32 file on the CPU.

### 9.9 Open questions

1. **Phone numbers.** GPU and NPU time per tile, the fp16 GPU accuracy (OpenCL), the JIT compile time, and whether a16w8 is right on the NPU.
2. **Tile size.** Suggested rule: 1024 when both sides of the photo are ≥ 1024, else 512. Revisit with phone times: 512 is ~30 % cheaper at 2000 px and skips more at 12 MP, while 1024 halves the drift.
3. **Use F?** Colour decontamination in the cut-out is the visible gain on fur against a coloured background, but it changes what a mask is in Prism (alpha plus colour).
4. **Band radius.** r = 16 px per 2000 px comes from the CPU trial. Not tuned here. A wider band costs tiles; a narrow band clips long hair.
5. **One NPU op.** The rank-3 MEAN could be fixed by a keepdim tweak in the rewrite. Worth it only if the NPU route proves useful.
6. **Weights licence.** Research-only (Adobe data). Accepted for Prism as open source and non-commercial; it would block any commercial build.
