# AI mask models for Select Subject / Select Background

Researched 2026-12-06. Tags: **VERIFIED** (read or hashed from the source, URL given), **INFERRED** (derived from verified facts, reasoning given), **UNVERIFIED** (not checked).

Scratch downloads and parse scripts live in the session scratchpad, not in the repo.

## 1. Summary

- **Recommended set: BiRefNet_lite only**, the v1 release with the Swin-T backbone (`BiRefNet-general-bb_swin_v1_tiny-epoch_232.onnx`). It is the only candidate with general-use weights, MIT terms on the code and the weights, and an official ONNX file.
- **BiRefNet-V2_lite exists.** Code: github.com/ZhengPeng7/BiRefNet-V2 (MIT). Weights: huggingface.co/ZhengPeng7/BiRefNet-V2_lite-DIS5K, the DINOv3 ViT-S+ checkpoint you described. Paper: arXiv 2611.11272.
- **V2_lite is not shippable yet.** Its author says general-use models are "not available yet", the released weights are trained on DIS5K-TR only, the weights fall under the DINOv3 License, and there is no ONNX export.
- **BiRefNet comparison: mixed evidence, no clear winner.** V2_lite scores better on DIS-VD (HCE 818 vs 1175), but the metric sets differ, the training data differs, and V2_lite is not cheaper (0.39 TMACs). Keep BiRefNet_lite as the only shipped model until V2 has general-use weights and an ONNX export.
- **IS-Net is not recommended now.** Code is Apache-2.0, but no weights license is stated, the DIS5K data is non-commercial, its published accuracy is lower, and the only ONNX file is a third-party conversion. Its op set is the most phone-friendly of the three, so it stays a fallback if the license question is resolved.
- **Blocking item before any shipment:** BiRefNet_lite's training list includes DIS5K-TR, whose terms say non-commercial research only. Whether that carries over to trained weights is a legal question. See section 6, item 1.
- **Mobile:** the shipped ONNX is fp32 (224 MB). It has no deformable conv op. Its graph carries several hundred index and expand ops (Gather 331, Expand 360, GatherND 80, ScatterND 72), most likely from the deformable conv export (INFERRED). NNAPI and CoreML do not list most of them as supported, so expect CPU fallback unless the export is reworked (section 5).

## 2. BiRefNet_lite (v1, Swin-T backbone)

| Field | Value | Status |
|---|---|---|
| Source repo | https://github.com/ZhengPeng7/BiRefNet | VERIFIED (README) |
| Paper | arXiv 2401.03407, "Bilateral Reference for High-Resolution Dichotomous Image Segmentation", CAAI AIR 2024 | VERIFIED (README) |
| Code license | MIT | VERIFIED (GitHub API `license.spdx_id`) |
| Weights license | MIT | VERIFIED (HF API tag `license:mit`, https://huggingface.co/api/models/ZhengPeng7/BiRefNet_lite) |
| Training sets (general, swin_v1_tiny) | DIS5K-TR, DIS-TEs, DUTS-TR_TE, HRSOD-TR_TE, UHRSD-TR_TE, HRS10K-TR_TE, TR-P3M-10k, TE-P3M-500-NP, TE-P3M-500-P, TR-humans | VERIFIED (README model table) |
| ONNX file | `BiRefNet-general-bb_swin_v1_tiny-epoch_232.onnx`, GitHub release `v1` (published 2024-05-13) | VERIFIED (release API) |
| ONNX URL | https://github.com/ZhengPeng7/BiRefNet/releases/download/v1/BiRefNet-general-bb_swin_v1_tiny-epoch_232.onnx | VERIFIED |
| ONNX size | 224,005,088 bytes | VERIFIED (downloaded, size matches API) |
| ONNX sha256 | `5600024376f572a557870a5eb0afb1e5961636bef4e1e22132025467d0f03333` | VERIFIED (computed; the rembg mirror has the same hash, https://github.com/danielgatis/rembg/releases/tag/v0.0.0) |
| HF PyTorch weights | `ZhengPeng7/BiRefNet_lite`, `model.safetensors`, 177,634,392 bytes, LFS sha256 `4417d89795250e698c3cb0ae8df15743810065f646f48a694fdfa7ca052d0815` | VERIFIED (HF API) |
| Same model as ONNX? | HF lite code uses backbone index 3 = `swin_v1_t`; param count from the ONNX is 44.62 M, matching the ~178 MB fp32 safetensors | INFERRED |
| Opset / producer | opset 17 (`ai.onnx`), ir 8, PyTorch 2.0.1 | VERIFIED (parsed with `onnx` 1.23.2, not run) |
| Variants | Only fp32 at 1024 for the tiny model. No fp16 or int8 file for it in the release. | VERIFIED (release asset list) |
| Input | `input_image`, float32, `[1,3,1024,1024]`, static | VERIFIED (graph) |
| Output | one tensor, `output_image`, `[1,1,1024,1024]`, produced by a `Conv`, so **logits, no sigmoid in the graph** | VERIFIED (graph) |
| Preprocess | RGB; resize to 1024x1024 with the aspect ratio squashed; `ToTensor` (0..1); ImageNet mean `[0.485,0.456,0.406]`, std `[0.229,0.224,0.225]` on the 0..1 scale | VERIFIED (README code and `tutorials/BiRefNet_pth2onnx.ipynb`) |
| Resize filter | `transforms.Resize((1024,1024))` on PIL, which is bilinear by default | INFERRED from torchvision defaults |
| Postprocess | `sigmoid`, then resize to the source size | VERIFIED (README) |
| Side outputs | The PyTorch eval forward returns a list of multi-scale maps and the last one is final. The ONNX has one output. | VERIFIED (code and graph) |
| Parameters | 44.62 M (sum of initializers) | VERIFIED (parse) |
| Compute | 170.5 GMACs from conv layers only, at 1024. Attention and MatMul are not counted, so the true total is higher. | INFERRED (graph shapes) |
| Published latency | ONNX SwinT ~93.8 ms on A100, reported as about 75% slower than PyTorch | VERIFIED (README); phone latency UNVERIFIED |
| Accuracy (DIS-VD) | S 0.882, wF 0.830, HCE 1175 (test set DIS-VD, general use) | VERIFIED (README table). Uses S-measure, not maxF. |

## 3. BiRefNet-V2_lite (DINOv3 ViT-S+)

**Existence: confirmed.** The name in the request matches the HF repo. The GitHub README does not use the word "V2_lite"; it calls this checkpoint "lite" and lists `BiRefNet-V2-DIS-bb_dino_v3_s_plus-epoch_36.pth`.

| Field | Value | Status |
|---|---|---|
| Source repo | https://github.com/ZhengPeng7/BiRefNet-V2 | VERIFIED |
| HF repo | https://huggingface.co/ZhengPeng7/BiRefNet-V2_lite-DIS5K | VERIFIED |
| Paper | arXiv 2611.11272, "BiRefNet-V2: Rethinking Bilateral Reference for High-Resolution Dichotomous Image Segmentation", dated 2026/11/08 | VERIFIED (arXiv page) |
| Release | HF models 2026-12-04 | VERIFIED (README news) |
| Code license | MIT (`LICENSE` file, GitHub API) | VERIFIED |
| Weights license | HF card `license:other`, ships `LICENSE-DINOv3.md`. README: released weights are MIT, but "use of the released weights must also follow the DINOv3 License". | VERIFIED |
| Backbone | DINOv3 ViT-S+ (`dino_v3_s_plus`, timm `vit_small_plus_patch16_dinov3.lvd1689m`), 35 M params total, 16 M trainable | VERIFIED (README, `config.json`) |
| General-use weights | "Not available yet." Released checkpoints are benchmark models for DIS5K. | VERIFIED (README) |
| Training data | DIS5K-TR (the checkpoint is named `BiRefNet-V2-DIS-...`) | INFERRED from the checkpoint name and README table |
| ONNX export | None published. README search for "onnx" finds nothing. | VERIFIED |
| Weights file | `model.safetensors`, 70,843,214 bytes, LFS sha256 `0157b3a8690cc807df3532b246b268fddd7794c6fc10b7c25b3152470dd5790c` | VERIFIED (HF API). Dtype UNVERIFIED (header fetch failed); size fits about 35 M params at 2 bytes, so bf16 is likely. |
| Input / preprocess | Resize to `config.size` = 1024x1024; ImageNet mean/std, same as v1 | VERIFIED (README quick start, handler) |
| Output | `model(x)` returns a list with one logit map (`[p1_out]`), then `.sigmoid()` is applied outside | VERIFIED (`modeling_birefnet_v2.py`, README) |
| Compute | 0.39 TMACs at 1024, 34.1 FPS on RTX 5090, 2.0 GB peak memory | VERIFIED (README table; the authors' tool, not comparable to my conv-only count) |
| Accuracy (DIS5K, S+ checkpoint) | DIS-TE1~4 maxF 0.911, HCE 792; DIS-VD maxF 0.907, HCE 818 | VERIFIED (README table) |
| Accuracy (L checkpoint, for context) | DIS-TE1~4 maxF 0.936, HCE 736; DIS-VD maxF 0.932, HCE 731 | VERIFIED (README) |
| Deformable conv | None in the V2 code (grep for `deform` finds nothing) | VERIFIED |

**License detail, DINOv3 text** (`LICENSE-DINOv3.md`, last updated 2025-08-19, read from the HF repo):
- Grants use, reproduction, distribution and modification, royalty-free. No non-commercial clause in the text. Commercial use is therefore not excluded (INFERRED).
- Distributing the materials requires giving recipients a copy of the agreement (section 1.b.i).
- Use must avoid military, nuclear, espionage and weapons end uses (section 1.b.v).
- Licensee indemnifies Meta against third-party claims from use or distribution (section 5.b).
- California law (section 7).
- The linked Acceptable Use Policy was not read (UNVERIFIED).

**Comparison with BiRefNet_lite:**

| Criterion | BiRefNet_lite (v1, Swin-T) | BiRefNet-V2_lite (DINOv3 S+) |
|---|---|---|
| DIS-VD HCE | 1175 (general-use training) | 818 (DIS5K-only training) |
| DIS-VD headline | S 0.882, wF 0.830 | maxF 0.907 (no S or wF for S+ in the README) |
| Training data | Broad general pool | DIS5K-TR only |
| Cost | 44.6 M params, 170 GMACs conv-only (true total higher) | 35 M params, 0.39 TMACs (authors' count) |
| General-use weights | Yes | No ("not available yet") |
| Official ONNX | Yes, fp32 | No |
| Weights license | MIT | MIT code, DINOv3 License on the weights |

**Verdict:** the evidence is mixed. V2_lite is ahead on the one metric both report (HCE), but the training sets differ, the metric sets differ, and V2_lite is not cheaper. Its weights are benchmark-only, so it cannot be compared to a general-use model on the target task. Keep BiRefNet_lite. Revisit V2_lite when a general-use V2 release and an ONNX export exist, and once the DINOv3 terms are cleared.

## 4. IS-Net (DIS "isnet-general-use")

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
| Compute | 159.7 GMACs (conv layers, at 1024) | INFERRED (graph); the BiRefNet paper's Table 7 lists 160 G and 44 M for IS-Net, which agrees |
| Accuracy (paper's IS-Net row) | DIS-VD maxF 0.791, wF 0.717, MAE 0.074, HCE 1116. DIS-TE1..4 maxF 0.740 / 0.799 / 0.830 / 0.827 | VERIFIED as reported in the BiRefNet paper, Table 4 (arXiv 2401.03407). Not checked against the DIS paper itself (its PDF is too large for the fetch tool). Presumably the academic `isnet.pth`, not the general-use checkpoint (INFERRED). |
| Accuracy (general-use checkpoint) | No published numbers found | UNVERIFIED |
| Op set | Conv (3x3 only), Relu, MaxPool, Concat, Resize (bilinear), Sigmoid, Add, Slice, Shape | VERIFIED (graph) |

**Verdict: not recommended now.** Weights license unknown, DIS5K training data is non-commercial, published accuracy is lower than BiRefNet's, and the ONNX is not official. Its op set is the best fit for NNAPI and CoreML of the three models. Keep it as a fallback if the weights license is confirmed and BiRefNet_lite does not perform on phones.

**Do not substitute RMBG-2.0.** BRIA's RMBG-2.0 is a BiRefNet-based model. The BiRefNet README says its weights are for non-commercial use only (VERIFIED, https://github.com/ZhengPeng7/BiRefNet README), and rembg says a paid agreement is required for commercial use (VERIFIED, rembg README).

## 5. Mobile and ORT

**Shared concerns**

- **Deformable conv (v1 lite).** The HF lite config sets `dec_att = ASPPDeformable` (VERIFIED, `birefnet.py` line 44). Its decoder uses `torchvision.ops.deform_conv2d` (VERIFIED, `models/deform_conv.py` section). The official ONNX has no `DeformConv` op. The notebook decomposes it with the third-party `deform_conv2d_onnx_exporter` at opset 17 (VERIFIED, `tutorials/BiRefNet_pth2onnx.ipynb`). The whole graph has 331 Gather, 80 GatherND, 72 ScatterND and 360 Expand nodes (VERIFIED, parse). Most of these are probably from the DCN export, but the split is INFERRED.
- **Native DeformConv.** The README says the opset-22 native DeformConv is "a large improvement" over the legacy path (VERIFIED, README line 232). Whether ORT's CPU EP runs it is UNVERIFIED.
- **LayerNorm and GELU.** The graph has 64 `LayerNormalization` and 24 `Erf` nodes (VERIFIED, parse).
- **ORT EP support (from ORT doc summaries):**
  - NNAPI: Gather only with constant indices; Resize only 2D; no GatherND, ScatterND, Expand, LayerNormalization or Erf in the list (VERIFIED via WebFetch summary of https://onnxruntime.ai/docs/execution-providers/NNAPI-ExecutionProvider.html).
  - CoreML: the NeuralNetwork table has no LayerNorm, Erf, GatherND, ScatterND or Expand. MLProgram lists LayerNorm and Erf. Resize needs constant sizes or scales (VERIFIED via WebFetch summary of https://onnxruntime.ai/docs/execution-providers/CoreML-ExecutionProvider.html).
  - XNNPACK: Conv, MaxPool, Resize (bilinear, 2D or 4D), Gemm and MatMul (2D). LayerNorm, Erf and Gather are not listed. Unsupported ops fall to the CPU EP (VERIFIED via WebFetch summary of https://onnxruntime.ai/docs/execution-providers/Xnnpack-ExecutionProvider.html).
- **ONNX slower than PyTorch.** The README reports the ONNX SwinT model at about 93.8 ms on A100, roughly 75% slower than PyTorch (VERIFIED). The likely cause is the decomposed deform conv (INFERRED).
- **Static 1024x1024.** The release ONNX has no dynamic axes, so it accepts only that size (VERIFIED, graph). A "fast" size needs a new export.
- **Precision.** Only fp32 exists for the tiny model (VERIFIED).

**What a phone export means concretely (BiRefNet_lite)**

1. **Pick a deform-conv path.** (a) Keep DCN and export with opset 19 or later, then check ORT's CPU EP runs `DeformConv`. This leaves NNAPI and CoreML with CPU fallback for that part (UNVERIFIED). (b) Replace DCN with a plain conv. The checkpoint's offset weights do not transfer, so this means fine-tuning (INFERRED). The `dec_att` option `ASPP` exists in the code (VERIFIED).
2. **Export.** Wrap the model to return only the final logit map. Use fixed 1024x1024, `input_image` in, `output_image` out, opset 17 or later. Avoid the third-party exporter if option (a) is available.
3. **Simplify.** Run constant folding and remove `Shape` and `Gather` chains left from the export (onnxsim, UNVERIFIED tool name).
4. **Precision.** Make an fp16 file for GPU and CoreML, and check parity. Try int8 only with calibration data and an IoU check against the fp32 mask (UNVERIFIED).
5. **ORT format.** Convert with the ORT tool for smaller load time (`python -m onnxruntime.tools.convert_onnx_models_to_ort`, UNVERIFIED from memory).
6. **Validate.** Compare the ONNX output to PyTorch on a test set (max abs diff, mask IoU). Log the ORT partition per EP (NNAPI, CoreML, XNNPACK) on a device.
7. **Measure.** Latency and peak memory on target phones. No phone numbers are published for any of the three models (UNVERIFIED).

**BiRefNet-V2_lite:** no public export. Export work would need a wrapper for `image2patches` (uses `F.pad` in reflect mode, `Tensor.unfold`, einops `rearrange`), the DINOv3 RoPE buffers (the code has a comment on timm RoPE buffers), and the window attention in the Semantically Guided Gate (VERIFIED, from the code). Whether torch's ONNX export accepts these is UNVERIFIED.

**IS-Net:** the rembg ONNX is already exported and uses NNAPI-friendly ops. It still needs a parity test, and the uint8 cast in preprocessing must be copied exactly (VERIFIED, `Inference.py`).

## 6. Open questions and unverified items

1. **Legal, decisive.** Does DIS5K's non-commercial term (VERIFIED) apply to weights trained on it? BiRefNet_lite's general training list includes DIS5K-TR (VERIFIED). The terms of DUTS, HRSOD, UHRSD, HRS10K, P3M-10k and TR-humans are UNVERIFIED, and the ones I checked elsewhere (COD10K) are non-commercial (VERIFIED, V2 README `docs/DATASETS.md` table). A decision is needed from the product owner, or a lawyer, before shipping any of these.
2. **HF lite vs ONNX.** The equivalence of `ZhengPeng7/BiRefNet_lite` and the swin_v1_tiny ONNX is INFERRED. The HF `model.safetensors` could not be fetched by range request (the response was an HTML page). A full download (177 MB) was not attempted.
3. **BiRefNet_lite full MACs.** The 170 GMACs figure counts conv layers only. Attention and MatMul cost is UNVERIFIED.
4. **V2_lite dtype and export.** The bf16 claim is INFERRED from file size. Export feasibility is UNVERIFIED.
5. **IS-Net primary numbers.** The DIS-VD and DIS-TE values come from the BiRefNet paper's Table 4, not from the DIS paper. The general-use checkpoint has no published numbers.
6. **IS-Net weights license.** Not stated by the DIS repo (UNVERIFIED). The rembg mirror is MIT for its code only.
7. **DINOv3 commercial terms.** The text has no non-commercial clause. The linked Acceptable Use Policy was not read (UNVERIFIED). Get a legal read before shipping any DINOv3-based weights.
8. **ORT EP claims** come from WebFetch summaries of ORT doc pages, not from the raw HTML.
9. **Phone performance:** none measured for any model. The README's "ONNX is 75% slower" claim was measured on an A100, not a phone (VERIFIED as reported).

## 7. Manifests

Only BiRefNet_lite is recommended. IS-Net and BiRefNet-V2_lite are not, so they have no manifest.

```toml
id = "subject.birefnet-lite"
name = "BiRefNet Lite"
kind = "subject"
license = "MIT"   # code (GitHub) and weights (HF card). Training-data terms still open: see section 6, item 1.
url = "https://github.com/ZhengPeng7/BiRefNet/releases/download/v1/BiRefNet-general-bb_swin_v1_tiny-epoch_232.onnx"
sha256 = "5600024376f572a557870a5eb0afb1e5961636bef4e1e22132025467d0f03333"
bytes = 224005088
[input]
name = "input_image"
sizes = [1024]          # static in the release ONNX; no other size is published
layout = "nchw"
# RGB, 0..1 after ToTensor, then (x - mean) / std
mean = [0.485, 0.456, 0.406]
std = [0.229, 0.224, 0.225]
[output]
name = "output_image"
index = 0               # the only output
activation = "sigmoid" # the graph output is a Conv: logits
```

## 8. Measured (2026-12-07)

Desktop CPU (this dev machine), 1024² input, warm run; the shipped catalog is `models/catalog.json`.

| Model | File | Python ORT 1.32 | Prism (Rust, ORT via `ort` rc.15) |
|---|---|---|---|
| BiRefNet_lite, upstream ONNX | 224 MB | 11 s | not timed |
| BiRefNet_lite, native `DeformConv` re-export | 181 MB | 2.5 s | 3.0 s (4.5 s first run) |
| IS-Net (rembg `isnet-general-use.onnx`) | 179 MB | 1.8 s | 1.2 s |

- **The re-export** (`models/export/birefnet.py`) replaces torchvision's `deform_conv2d`, which the upstream export decomposes into ~16,000 gather and scatter nodes, with ONNX's `DeformConv` (opset 19). It reproduces the upstream output: on a test photo the mean difference is 0.0004 and 99% of pixels are within 1/255. The file is `sha256 f7dcb47af20f5a06a27536e6af72d3f31f2db351303ade744a9f68c751a1ab02`, 180,853,776 bytes. It runs in Prism through `cargo test -p prism-ml --release -- --ignored real_model` (see that test).
- **The catalog still points BiRefNet at the upstream file**, until the re-export is uploaded to a Release of this repo. Then change its `url`, `sha256` and `bytes` to the values above.
- **Phones:** not measured on a device yet. Android loads ORT 1.22.0 from the official AAR (`scripts/build-apk.sh`), with XNNPACK. ORT's CPU provider implements `DeformConv` since 1.20 (UNVERIFIED on Android).
- **BiRefNet-V2_lite** is left out (section 1): no general-use weights and no ONNX.
- **IS-Net is in the catalog** because it was chosen for the app, despite section 1. Settings shows its licence as unstated.

## 9. IS-Net as LiteRT files (2026-12-07)

IS-Net (the rembg `isnet-general-use.onnx` from section 4) converted to `.tflite` for the LiteRT CPU, GPU and MediaTek NPU paths, with the accuracy cost of each precision measured. Script: `models/export/isnet_litert.py` (header has the pinned setup). Photo ids: `models/export/isnet_litert_photos.json`. Files are written to `target/models/` and are not committed.

**Recommendation**

| Target | File | Why |
|---|---|---|
| CPU | `isnet-int8.tflite` | 4x faster than fp32 on the dev machine (0.37 s vs 1.45 s, 4 threads), mean IoU 0.969. Use `isnet-int8-mixed.tflite` (0.58 s, IoU 0.986) if mask edges matter more than speed. |
| GPU | `isnet-fp16.tflite` | Same masks as fp32 (IoU 0.9999) at half the size. The GPU delegate computes in fp16 anyway. |
| NPU (Dimensity 9400) | `isnet-int8.tflite` | Every conv is int8 with per-channel weights; nothing in float but the edges. Not run on a device. |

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
