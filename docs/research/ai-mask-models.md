# AI mask models for Select Subject / Select Background

Researched 2026-12-06. Tags: **VERIFIED** (read or hashed from the source, URL given), **INFERRED** (derived from verified facts, reasoning given), **UNVERIFIED** (not checked).

Scratch downloads and parse scripts live in the session scratchpad, not in the repo.

## 1. Summary

- **Shipped:** IS-Net (`isnet-general-use`), the fast model. Phones run `isnet-fp16.tflite` on the GPU (~165 ms, IoU 0.986 against full precision); desktop runs the rembg ONNX file. Section 2 has the model, section 3 the LiteRT files, section 5 the NPU study.
- **NPU (Dimensity 9400):** every 8-bit-activation IS-Net file computes a wrong mask there (IoU ≈ 0.39); int16 activations with int8 weights (`isnet-a16w8`) run at 120 ms, IoU 0.953. Section 5.
- **People model:** undecided (section 4).
- **Medium and heavy models, edge refinement:** being researched separately.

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
