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
- **Mobile:** the shipped ONNX is fp32 (224 MB). It has no deformable conv op. Its graph carries several hundred index and expand ops (Gather 331, Expand 360, GatherND 80, ScatterND 72), most likely from the deformable conv export (INFERRED). NNAPI and CoreML do not list most of them as supported, so expect CPU fallback unless the export is reworked (section 5). Reworked since: section 8 (desktop ONNX with native `DeformConv`) and section 10 (LiteRT files whose ops all run on the GPU delegate).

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

- **The re-export** (`models/export/birefnet_litert.py onnx`; it replaced `models/export/birefnet.py`, which no longer runs against the current upstream `config.py`) replaces torchvision's `deform_conv2d`, which the upstream export decomposes into ~16,000 gather and scatter nodes, with ONNX's `DeformConv` (opset 19). It reproduces the upstream output: on a test photo the mean difference is 0.0004 and 99% of pixels are within 1/255; against the PyTorch model on section 10's 30 photos, mean IoU 1.0000. It runs in Prism through `cargo test -p prism-ml --release -- --ignored real_model` (see that test).
- **The catalog points BiRefNet at the re-export**, hosted on the pre-release `models-birefnet-litert-1` of this repo: `birefnet-lite.onnx`, 180,819,999 bytes, `sha256 32677542759ffc03a52e5968744a152bf64b3cf6f9267a947e8db4fa32afe54a`. The hash differs from the first re-export (`f7dcb47…`, 180,853,776 bytes) because it was exported with a different torch version (2.9.1); same graph.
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
| NPU (Dimensity 9400) | none yet | `isnet-int8` runs 2.5x faster than the GPU there but its mask is wrong (IoU 0.385). Section 12 has the study. |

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

## 10. BiRefNet Lite as LiteRT files (2026-12-07)

**Removed from the app (2026-12-07).** On the owner's phone (Dimensity 9400) BiRefNet Lite did not work at all, so it was taken out of `models/catalog.json` and `models/bench.json`. The files stay on the `models-birefnet-litert-1` release and the export script stays for reference. IS-Net remains the fast model; a medium and a heavy phone model are being researched in its place.

BiRefNet Lite (section 2, general use, Swin-T, the epoch-232 PyTorch weights) converted to `.tflite` for Prism's LiteRT CPU, GPU and NPU paths, with the accuracy cost of each precision measured against the PyTorch model. Script: `models/export/birefnet_litert.py` (header has the pinned setup). GPU op check: `models/export/litert_gpu_ops.py`. Same 30 eval photos and calibration photos as section 9 (`models/export/isnet_litert_photos.json`). Hosted on the pre-release `models-birefnet-litert-1` of this repo, together with the desktop ONNX from section 8.

**Recommendation**

| Target | File | Why |
|---|---|---|
| GPU (default) | `birefnet-fp16.tflite` | Same masks as fp32 (mean IoU 0.9999, worst 0.999) at half the size. In the catalog. |
| CPU | `birefnet-fp16.tflite` | No int8 file is faster and accurate: static int8 fails (below), and int8 weights compute in float, so they are no faster than fp16. |
| NPU (Dimensity 9400) | `birefnet-fp16.tflite`, to try | Static int8, the usual NPU format, is unusable for this model. An fp16 graph is the only candidate left. Not run on a device. Open risks: whether NeuroPilot compiles GATHER with runtime indices, and a 4,953-op graph. |
| Smaller download | `birefnet-int8-weights.tflite` | 50 MB instead of 93 MB, mean IoU 0.992, worst 0.930. Same speed and memory as fp32 once loaded, because the weights are dequantized at load. In the bench, not the catalog. |

**Files** (all float32 I/O)

| File | Bytes | sha256 | Hosted |
|---|---|---|---|
| `birefnet-fp32.tflite` | 181,707,072 | `22cf3f60551f7032142a8a62eaf767b3731908b70c481b02b24d5e1301ba6bdd` | yes |
| `birefnet-fp16.tflite` | 93,321,920 | `a088e82849222377de85219089ba45393bc8f38bfe0e0ad6e291c804effdd3c6` | yes |
| `birefnet-int8-weights.tflite` | 50,006,512 | `edcb115500219a0c860dbe87239f02ded1fbae4257655c9104d6c103e8bcdfc9` | yes |
| `birefnet-int8.tflite` | 51,227,984 | `21efed53859f480a903c197cb72e4afb8d2764266b89d55f9238d84f6fdcbefb` | no (fails) |
| `birefnet-int8-mixed.tflite` | 56,472,976 | `9aa72017e79c9acd3b38395376f832d6341649675df42fc9064f6723cdf09bd2` | no (fails) |
| `birefnet-lite.onnx` (desktop, section 8) | 180,819,999 | `32677542759ffc03a52e5968744a152bf64b3cf6f9267a947e8db4fa32afe54a` | yes |

URLs: `https://github.com/bitmvk/prism/releases/download/models-birefnet-litert-1/<file>`. The hashes are for this export run. A different package build may not reproduce them.

**I/O, same for every file**

- Input `input_image`, float32, `[1,3,1024,1024]`, NCHW, RGB, ImageNet mean/std on 0..1. Same as the ONNX. Tensor name in the graph: `serving_default_input_image`.
- Output `output_image`, float32, `[1,1,1024,1024]`, logits (apply a sigmoid), same as the ONNX. Tensor name: `serving_default_output_image_output`.
- Signature `serving_default`. Prism uses the first input and output by position, so the catalog entry is the ONNX entry with `"format": "tflite"`.
- Ops (fp32, 4,727): RESHAPE 932, MUL 608, ADD 589, SLICE 448, TRANSPOSE 245, SUB 229, LOGICAL_AND 200, FULLY_CONNECTED 195, MEAN 133, CONCATENATION 107, CAST 100, GATHER 93, SUM 93, CONV_2D 83, GREATER_EQUAL 80, LESS_EQUAL 80, SELECT 72, PAD 70, SQUARED_DIFFERENCE 64, RSQRT 64, BATCH_MATMUL 48, FLOOR 40, STRIDED_SLICE 36, SOFTMAX 24, GELU 24, LOGISTIC 23, RESIZE_BILINEAR 21, SELECT_V2 16, NOT_EQUAL 5, EQUAL 5. fp16 and int8-weights add 226 DEQUANTIZE (weights). Static int8 adds 81 QUANTIZE and 65 DEQUANTIZE.

**GPU: ops left to the CPU.** None, by a static check: `litert_gpu_ops.py` reports 0 of 4,727 (fp32), 0 of 4,953 (fp16, int8-weights) and 0 for the static int8 files. The check uses the delegate's op list (LiteRT `model_builder.cc`), its at-most-4-D rule and the 1-D GATHER indices rule. It does not check per-op details (broadcasts, constant operands, op versions), so the device answer is Settings' performance test, which reports whether every op ran on the GPU. TensorFlow 2.22's `Analyzer(gpu_compatibility=True)` was no help: it also passes TOPK_V2 and CUMSUM. Before the rewrites below, the first export left 330 ops to the CPU (GATHER_ND, BROADCAST_TO and 5-D attention tensors).

**Graph rewrites** (all in the script, all exact up to float rounding)

- **Deformable conv.** LiteRT has no deformable conv. `torchvision.ops.deform_conv2d` becomes: sample positions computed in the graph, bilinear corners looked up as rows of an `[H*W+1, C]` pixel table (the last row is zero, for corners outside the image), weighted, then a FULLY_CONNECTED with the conv weights. The lookup is `F.embedding`, which litert-torch emits as EMBEDDING_LOOKUP; a flatbuffer pass rewrites it to GATHER (axis 0), which the GPU delegate takes. Plain indexing would give GATHER_ND, which it does not take. Lookups are chunked to at most 2^24 gathered elements.
- **Swin attention and window partition** use 4-D tensors only (batch 1), because the delegate takes at most 4 dimensions.
- **Head:** the final 1×1 conv runs before the last bilinear upsample instead of after (both are linear), so no 96-channel 1024² tensor exists.
- The zero row comes from a 3-D PAD. A concatenated constant row made the int8 quantizer fail ("ranks of scales … must be the same as the tensor rank").

**Accuracy** against the PyTorch model (torchvision `deform_conv2d`) on CPU, same preprocessing, 30 COCO val2017 photos (section 9), masks thresholded at 0.5 after a sigmoid. MAE is on the sigmoid output. Time is the median over 29 runs, 4 threads, `ai-edge-litert` 2.3.0 with XNNPACK (delegate node fusion off, see below), on a machine that was not idle. Static int8 was calibrated on 32 photos.

| File | MB | Mean IoU | Worst IoU (photo) | MAE | Worst MAE | ms / run | Passes (mean ≥ 0.95, worst ≥ 0.90) |
|---|---|---|---|---|---|---|---|
| `birefnet-lite.onnx` (ORT 1.32) | 180.8 | 1.0000 | 1.000 | 0.0000 | 0.0000 | 5851 | yes |
| `birefnet-fp32` | 181.7 | 1.0000 | 1.000 (76547) | 0.0000 | 0.0000 | 10184 | yes |
| `birefnet-fp16` | 93.3 | 0.9999 | 0.999 (76547) | 0.0000 | 0.0002 | 10224 | yes |
| `birefnet-int8-weights` | 50.0 | 0.9921 | 0.930 (76547) | 0.0017 | 0.0200 | 9737 | yes |
| `birefnet-int8` | 51.2 | 0.6458 | 0.000 (395633) | 0.1214 | 0.4676 | 7950 | no |
| `birefnet-int8-mixed` | 56.5 | 0.6458 | 0.000 (395633) | 0.1214 | 0.4676 | 9805 | no |

Worst photo ids are COCO val2017 numbers. IoU here is agreement with the PyTorch model, not with a ground-truth mask.

**In Prism (Rust, LiteRT 2.4.1 `libLiteRt.so`, CPU, this machine):** `cargo test --release -p prism-ml --test litert real_tflite_model -- --ignored` on COCO #40757 against the PyTorch mask. `birefnet-fp16`: IoU 0.9986, mean difference 0.0001, 13.2 to 14.1 s warm, peak RSS 5.9 GB. `birefnet-int8-weights`: IoU 0.9984, mean difference 0.0002, 13.4 s warm, same RSS. The 0.9986 (vs 0.9999 in Python) is the app's own resize and colour path, not the model.

**Quantisation attempts** (calibration on 32 photos, IoU and MAE on the same 30 photos)

| Attempt | File | Mean IoU | Worst IoU | MAE |
|---|---|---|---|---|
| Static int8, float kept for the sampling grid, attention logits/softmax and Swin's mask ops | `birefnet-int8` | 0.6458 | 0.000 | 0.1214 |
| Same, plus the last decoder stage and head in float | `birefnet-int8-mixed` | 0.6458 | 0.000 | 0.1214 |
| Same as `int8`, plus the whole Swin backbone in float (decoder int8) | `birefnet-int8-decoder` (131.9 MB) | 0.9757 | 0.542 | 0.0040 |
| Same as `int8`, but only the backbone int8 (decoder float) | `birefnet-int8-backbone` (101.0 MB) | 0.5726 | 0.000 | 0.1384 |
| int8 weights (per-channel), float activations and compute | `birefnet-int8-weights` | 0.9921 | 0.930 | 0.0017 |

- **int8 activations in the Swin backbone break the model.** With only the backbone int8, the masks are gone (worst IoU 0). With only the decoder int8, the mean is acceptable but one photo drops to 0.54. A likely cause is Swin's activation outliers (LayerNorm inputs, MLP outputs) that one per-tensor int8 range cannot cover (INFERRED, not traced to a tensor). Section 9's lever, more calibration photos, does not fix a backbone that loses the mask on every photo. int16 activations (which rescued IS-Net's accuracy) were not tried: section 9 measured 108 s per run on the CPU for IS-Net, and the NPU's int16 support is unverified.
- **Weight-only int8 is accurate** and saves download size only.

**What did not work, or needed a workaround**

- **Toolchain.** litert-torch 0.10.0 from PyTorch, not onnx2tf from the ONNX: the ONNX has either ~16k gather/scatter nodes (upstream) or `DeformConv` (section 8), and neither converts. Pins that matter: `torchao==0.17.0` (newer fails to import with torch 2.9.1), `jax==0.11.2` (jax 0.12's GELU lowering emits `vhlo.fma_v1`, which litert-torch cannot serialise: "Failed to serialize StableHLO to plugin version 1.19.0").
- **XNNPACK memory in the Python interpreter.** With default delegate node fusion, each fused XNNPACK partition keeps its own buffers. For this graph that was over 5 GB and 504 s per run with swapping on an 11 GB machine. With `experimental_disable_delegate_node_fusion=True`: about 3 GB and 10 s. **Prism's runner peaks at 5.9 GB on the CPU** (above), likely the same cause (INFERRED). That is a risk on phones that fall back to the CPU. Not changed here. On the GPU path XNNPACK is not used.
- **Calibration memory.** The quantizer's default calibration keeps every intermediate tensor (45 GB here), and its sufficiency check builds the same interpreter. The script uses `CalibrationMode.CALIBRATION_PROFILER_BASED` (min/max only) and replaces the check with an assert that every tensor got a range.
- **Untested:** GPU and NPU on a device (this machine has neither). The bench cases below run them from Settings.

**Bench cases** (`models/bench.json`, model "BiRefNet Lite"): `bench.birefnet-onnx` (desktop reference), `bench.birefnet-fp32` (LiteRT reference), `bench.birefnet-fp16`, `bench.birefnet-int8-weights`. Settings' performance test asks which model to test and compares each file with that model's own reference.

**Licence.** Code MIT and weights MIT (section 2). The hosted files are conversions of those weights. The open question from section 6, item 1 (DIS5K-TR in the training data, non-commercial terms) applies unchanged.

## 11. People model: candidates considered (undecided)

**Not chosen.** The owner will pick a people (portrait matting) model later. Nothing here is converted, hosted or in the catalog. Notes from a first pass, 2026-12-07:

| Candidate | Notes | Licence evidence |
|---|---|---|
| MODNet, photographic portrait matting (https://github.com/ZHKKKe/MODNet) | 6.5 M params (MobileNetV2), matting output, official ONNX (opset 11, any input size). Last commit 2022. Training-data terms not checked. | README: "The code, models, and demos in this repository … are released under the Apache License 2.0" (VERIFIED) |
| RobustVideoMatting | GPL-3.0 | VERIFIED (GitHub API) |
| rembg `u2net_human_seg` | 320 px segmentation, not matting | Repo Apache-2.0; weights terms not stated (UNVERIFIED) |
| BiRefNet-portrait | Swin-L, several times BiRefNet Lite's cost | MIT (HF tag, VERIFIED) |
| BiRefNet_lite-matting | Same network and cost as section 10; trained on P3M-10k and other matting sets with research-only or unchecked terms | MIT (HF tag, VERIFIED) |
| MediaPipe selfie segmenters | 256×256 input, coarse on photos | Repo Apache-2.0; model-card terms UNVERIFIED |
| PP-HumanSeg v2 / PP-Matting (PaddleSeg) | Low-resolution segmentation, or a Paddle → ONNX conversion with no mobile-size variant | Repo Apache-2.0; weights terms UNVERIFIED |

## 12. IS-Net int8 on the MediaTek NPU (2026-12-07)

**The problem.** Settings' performance test on the owner's phone (vivo X200 Pro, Dimensity 9400 / MT6991, LiteRT 2.4.1 on-device (JIT) MediaTek compiler plugin) gave, for section 9's files, IoU against the fp32 CPU mask:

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

**Candidates** (hosted on the pre-release [`models-isnet-npu-1`](https://github.com/bitmvk/prism/releases/tag/models-isnet-npu-1); script `models/export/isnet_npu.py`, AOT `models/export/litert_aot_mediatek.sh`). All have float32 I/O and the same tensors as section 9. Host CPU: `ai-edge-litert` 2.3.0, 4 threads, against `isnet-fp32.tflite` (IoU at 0.5 after min-max normalisation), same 30 photos and 128 calibration photos as section 9. "40757" is the performance test's own photo.

| File | What it is / what it tests | Bytes | sha256 | Mean IoU | Worst IoU | MAE | IoU on 40757 |
|---|---|---|---|---|---|---|---|
| `isnet-int8` (section 9, baseline) | as released | 44,495,344 | `c6a70af1…0bb206` | 0.9693 | 0.904 | 0.0115 | 0.904 |
| `isnet-int8-zp` | the three zero-point-0 tensors moved to zero point −1 (same scale; black clips by 0.0025). **Tests QUANT8_SYMM** | 44,495,344 | `fdf1dea36ca3a68a618882f30ef4fb9abd997aea31c4bf7dfb0c106c924c7f9e` | 0.9691 | 0.895 | 0.0111 | 0.895 |
| `isnet-int8-zp-dq` | as `zp`, each of the 62 int8→int8 requantizes split into DEQUANTIZE → QUANTIZE (same numbers). **Tests requantize** | 44,502,680 | `a5e49bb204898253d304f66ac75ab18b1c905ecd750024a2ca8a029b76fc29b7` | 0.9692 | 0.902 | 0.0113 | 0.910 |
| `isnet-int8-zp-norq` | as `zp`, requantizes removed: tensors linked through them share one widened scale; biases rescaled. Requantize-free and all-integer, at an accuracy cost | 44,493,112 | `f9e13b1da873795362bd613145351566139fb102bd9d6e86af44dde38f25bf9f` | 0.9522 | 0.823 | 0.0106 | 0.823 |
| `isnet-uint8-norq` | per-tensor int8 weights, `norq`, then exactly converted to uint8 (activations and weights). The classic NNAPI QUANT8_ASYMM path: ReLU outputs have zero point 0, no int8 at all. **Tests int8 asymmetric (zero point −128, #12804)** | 44,148,952 | `ef21d47e4be8665681f34ea281e5b21ef3832d0a40826c0f47821ac575f3b22c` | 0.9529 | 0.800 | 0.0111 | 0.845 |
| `isnet-a16w8` | int16 symmetric activations, per-channel int8 weights, int64 biases. **Tests the int16 path** | 44,555,008 | `de49b5644d5f831c1a66a1f932f2892bb3201a489efac9067541919b381bc268` | 0.9932 (5 photos) | 0.985 | 0.0013 | 0.985 |
| `isnet-int8-mt6991` | `isnet-int8` unchanged, AOT-compiled for MT6991 (one DISPATCH_OP, NPU only). **Tests the phone's JIT compile vs the host SDK** | 44,946,288 | `16b9d512ac610e317fcf817fb6a4505522cb7a05b7e72e44f0aa995fe854af72` | (NPU only) | | | |

`isnet-int8` sha256: `c6a70af191c506762c4b8e8ddb6886164db14843c64fb21c55fdfb765f0bb206`. For comparison, per-tensor int8 weights alone (`isnet-int8pt`, not hosted): mean 0.9667, worst 0.870, 0.870 on 40757.

- **Host times are not comparable** to section 9: another job kept this machine's load average near 3, so every int8 file took about 1.9 s per run (section 9: 0.37 s). a16w8 took 77 s per run (int16 conv has no fast CPU kernel, section 9), so it was checked on 5 photos only.
- **`norq` costs accuracy** (0.952, worst 0.82): some decoder tensors' scales grow up to 6.5x so they can be shared. `dq` keeps the numbers, at the cost of 62 float hops (fp16 on the NPU).
- **a16w8 bias:** two channels of `stage4d/rebnconvin` (near-dead: max |w| 3e-5) saturate at −2^31. That still fits the plugin's int64→int32 cast and does not affect the host result.
- **Reproducibility:** the `edit` command reproduces the hosted `zp`, `zp-dq`, `zp-norq` and `uint8-norq` files byte for byte from `isnet-int8` / `isnet-int8pt`. `isnet-int8pt` and `isnet-a16w8` come from one min/max calibration, reused for both recipes. AOT is not reproducible byte for byte (above).
- **What failed on the way:** the first `norq` left the conv biases at their old scale (bias scale is input scale × weight scale), and every mask was empty (IoU 0). Fixed in the script.

**Bench cases** (`models/bench.json`, model "IS-Net NPU study"): reference `bench.isnet-npu-fp16` (section 9's fp16 file on the CPU; it matched fp32 at IoU 1.000 on the phone), then `int8` (NPU), `int8-zp`, `int8-zp-dq`, `int8-zp-norq`, `uint8-norq` (CPU and NPU), `a16w8` and `int8-mt6991` (NPU only). The download is 132 MB of section 9 files (under new ids, so downloaded again) plus 267 MB of new files.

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

## 13. Medium and heavy models (2026-12-07)

Question: a medium and a heavy mask model next to IS-Net (fast). Criteria in order: edge accuracy, LiteRT conversion with standard ops, commercial licence (code, weights and training data), size, phone speed. Research only: nothing downloaded beyond model cards, licence files, papers and small metadata. Sections 1–12 still hold except where 13.7 says so.

**Headline.** No candidate is licence-clean today. Every high-accuracy general DIS model (BiRefNet general, BiRefNet_HR, MVANet, BEN2) is trained on DIS5K-TR, and DIS5K's terms are non-commercial (section 4). The one clean-looking option, InSPyReNet, is trained on DUTS-TR, whose terms I could not verify. Both slots are blocked on the same legal question as the current BiRefNet lite and IS-Net.

Tags: **VERIFIED** (read in a source, URL given), **INFERRED** (derived, reasoning given), **UNVERIFIED** (not checked).

### 13.1 Method and budget

- **Phone time** = MACs × 1.06 ms per GMAC. The constant is IS-Net's measured 170 ms on the owner's phone GPU over 160 GMAC (section 4). Linear scaling is INFERRED. Attention-heavy models get ×1.5 for memory-bound ops (INFERRED). Expect ±2×. No candidate has been measured on a device.
- **Budget:** heavy ≤ 25× IS-Net FLOPs (≤ ~4 TMAC) and ≤ 5 s per photo including passes. Medium target ≤ ~1 s (INFERRED: "between IS-Net and heavy").
- **Input size** counts only if the model was trained at that size or its authors show it works there (owner rule).
- **Metrics.** S = S-measure, wF = weighted F (Fβω), Fβmax = max F, E = E-measure, M = MAE, HCE = human correction effort (lower is better), SAD/MSE for Composition-1k matting. Each paper's numbers come from its own protocol, so cross-paper gaps are only indicative.

### 13.2 Published cost, 1024² (same source)

BiRefNet paper Table 7, the only table here with params and MACs for several models (**VERIFIED**, https://arxiv.org/html/2401.03407v5):

| Model | Params | MACs (G) | Runtime ms (paper GPU) | DIS-TEs HCE / Fω | Phone est. ms (×1.06; ×1.5 if attention) |
|---|---|---|---|---|---|
| IS-Net | 44 M | 160 | 16.0 | 1016 / .726 | 170 (measured) |
| BiRefNet Swin-T (lite) | 39 M | 231 | 40.9 | 980 / .822 | 245–370 (INFERRED) |
| BiRefNet PVTv2-b2 | 35 M | 195 | 47.8 | 969 / .838 | 207–310 (INFERRED) |
| BiRefNet Swin-B | 101 M | 561 | 61.4 | 954 / .855 | 590–890 (INFERRED) |
| BiRefNet Swin-L | 215 M | 1143 | 83.3 | 916 / .858 | 1210–1810 (INFERRED) |

Correction to section 2: the lite model is 231 GMAC in total, not 170. The 170 figure was conv-only (section 2 already says the true total is higher). The params are 39 M in the paper; section 2's 44.6 M is an ONNX initializer count and is not reconciled here (INFERRED).

### 13.3 Dataset terms that decide the verdicts

| Dataset | Terms found | Verdict | Source |
|---|---|---|---|
| DIS5K (DIS-TR/VD/TE) | Non-commercial research and education. Commercial use prohibited without permission. Distribution prohibited. | **Blocks** any weights trained on it | section 4 (VERIFIED earlier); https://xuebinqin.github.io/dis/index.html |
| DUTS-TR | No authors' licence text found. A mirror labels cc-by-nc-4.0 (the mirror's choice). Voxel51 and Dataset Ninja say unknown. | **UNKNOWN**. Check the original page before relying on it | https://huggingface.co/datasets/nobg/DUTS (VERIFIED, mirror); https://huggingface.co/datasets/Voxel51/DUTS (VERIFIED, "unknown") |
| AIM-500 | Release agreement: MIT. Cite the paper. Image copyright stays with the original owners. | Clear (MIT), with the image-copyright caveat | https://jizhizili.github.io/files/aim_dataset_agreement/AIM-500_Dataset_Release_Agreement.pdf (VERIFIED, read) |
| P3M-10k | Release agreement: MIT. Indemnity. Image copyright stays with the original owners. | Clear (MIT), same caveat | https://jizhizili.github.io/files/p3m_dataset_agreement/P3M-10k_Dataset_Release_Agreement.pdf (VERIFIED, read) |
| Adobe Deep Image Matting (source of Composition-1k) | FBA's README: its models are "covered by the Adobe Deep Image Matting Dataset License Agreement … noncommercial purposes" | **Blocks** Composition-1k-trained weights (FBA, ViTMatte) | https://github.com/MarcoForte/FBA_Matting (VERIFIED). Composition-1k's own terms not found; access is through the authors and backgrounds come from COCO and VOC (search, UNVERIFIED) |
| Distinctions-646 | No licence text. A listing says "Other", for educational use | UNCLEAR | https://hyper.ai/en/datasets/19455 (VERIFIED, listing only) |
| HRSOD, UHRSD, HRS10K, PPM-100, HIM2K, AM-2k, TR-humans, Human-2k/BG-20k | Not checked | UNVERIFIED | — |

### 13.4 Medium slot: candidates

Ranked by edge accuracy that is verified, then by licence.

| Rank | Model | Params / FLOPs | Trained size | Key metrics | Conversion risk | Licence verdict | Est. phone time | Over budget? |
|---|---|---|---|---|---|---|---|---|
| M1 | **InSPyReNet-SwinB, DUTS-TR checkpoint** (https://github.com/plemeri/InSPyReNet) | ~93 M (INFERRED from the 374 MB fp32 ONNX, https://huggingface.co/PinkPixel/inspyrenet-onnx); MACs not published | 384² LR and 1024² HR, pyramid blending. **No HR training data** (VERIFIED, paper) | DUTS-TE Sα .931 / Fmax .927 / MAE .024; DAVIS-S Fmax .959; HRSOD-TE Fmax .949; UHRSD-TE Fmax .938 (VERIFIED, paper Tab. 3, https://openaccess.thecvf.com/content/ACCV2022/papers/Kim_Revisiting_Image_Pyramid_Structure_for_High_Resolution_Salient_Object_Detection_ACCV_2022_paper.pdf) | Medium-high. Swin-B (LayerNorm, GELU, windowed attention, same class as BiRefNet's Swin). Pyramid blending stays on the host (INFERRED) | Code MIT (VERIFIED, GitHub API). Checkpoint has no stated licence (VERIFIED, model zoo). Trained on DUTS-TR, so **UNKNOWN** until DUTS is clear | 2.4–5 s (INFERRED: InSPyReNet runs at 2.2 FPS on an RTX 3090 and MVANet at 4.6 FPS, both VERIFIED at https://arxiv.org/html/2404.07445v1; so InSPyReNet ≈ 2× MVANet) | Not over 5 s, but well over the ~1 s medium target |
| M2 | InSPyReNet-Res2Net50, DUTS-TR | Not published; conv-only backbone | 384² LR and 1024² HR | DUTS-TE Sα .904 / Fmax .892 / MAE .035 (VERIFIED, paper backbone table). The paper does **not** use Res2Net50 for HR, citing ERF limits (VERIFIED) | Low (conv only; INFERRED) | As M1 (UNKNOWN until DUTS is clear) | Not estimated (no MACs); should be below M1 (INFERRED) | No (INFERRED) |
| — | BiRefNet Swin-T (lite), reference only | 39 M / 231 GMAC (VERIFIED) | 1024 | DIS-VD S .882 / wF .830 / HCE 1175 (VERIFIED, https://github.com/ZhengPeng7/BiRefNet) | High (DCN and Swin). Failed on the owner's phone (section 10) | **BLOCKED** (DIS5K) | 0.25–0.37 s (INFERRED) | No. Removed |

**Note.** The DIS5K-trained InSPyReNet checkpoints in the model zoo (for example SwinB DIS5K and the "Plus Ultra" mixes) are not usable. Only the "DUTS-TR" checkpoint avoids DIS5K (VERIFIED, model zoo list).

### 13.5 Heavy slot: candidates

| Rank | Model | Params / FLOPs | Trained size | Key metrics | Conversion risk | Licence verdict | Est. phone time | Over budget? |
|---|---|---|---|---|---|---|---|---|
| H1 | **BiRefNet, general, swin_v1_large** (https://github.com/ZhengPeng7/BiRefNet) | 215 M / 1143 GMAC (VERIFIED, paper Tab. 7) | 1024 | DIS-VD S .911 / wF .875 / HCE 1069 (VERIFIED, README). Training includes DIS5K-TR, DIS-TEs, DUTS-TR_TE, HRSOD, UHRSD, HRS10K, P3M-10k and TR-humans (VERIFIED, README) | High. DCN plus Swin, as with lite, which failed on the phone. The official release has ONNX for every weight (VERIFIED, README), but it is DCN-decomposed like lite (INFERRED) | Code MIT (VERIFIED, README). The 1024 model's HF tag was not fetched (UNVERIFIED; the HR and matting cards are MIT). **BLOCKED**: DIS5K-TR in the training set | 1.2–2.4 s (INFERRED) | No |
| H2 | **BEN2 Base** (https://huggingface.co/PramaLLC/BEN2) | ~95 M (INFERRED from 381 MB fp32 safetensors). Architecture expands MVANet's core ideas, plus a confidence refiner (VERIFIED, https://arxiv.org/abs/2501.06230). Backbone not confirmed (UNVERIFIED) | 1024 (INFERRED) | DIS-VD (VERIFIED, BEN paper Tab. 1). Base: Fβmax .923 / S .916 / M .031. Base+Refiner: Fβmax .919 / Fβω .896 / Eφm .959 / S .917 / M .027 | Low-medium. An official ONNX exists: `BEN2_Base.onnx` 223 MB (VERIFIED, HF file list). Community int8 (131 MB) and int4 (93 MB) (VERIFIED, https://huggingface.co/moonbox-dev/BEN2-ONNX). **The refiner has no published ONNX** (UNVERIFIED) | **BLOCKED**: DIS5K, plus a proprietary 22K-image set (VERIFIED, HF card). The card says the open Base is MIT and a commercial model is sold separately | 1.2–2.4 s (INFERRED) | No |
| H3 | MVANet (https://github.com/qianyu-dlut/mvanet) | ~94 M (VERIFIED, BEN paper text, which describes MVANet); Swin-B, 5 views (1 global + 4 patches, VERIFIED, MVANet ablation) | 1024 | DIS-VD Fβmax .913 / Fβω .856 / Eφm .938 / S .905 / M .036 (VERIFIED, BEN Tab. 1). DIS-TE1 maxF .893, DIS-TE2 .925 (VERIFIED, MVANet arXiv table). 4.6 FPS on RTX 3090 (VERIFIED) | High. Multi-view batching plus Swin | Code MIT (VERIFIED, GitHub API). **BLOCKED**: weights trained on DIS5K (VERIFIED, README) | 1.2–2.4 s (INFERRED) | No |
| H4 | BiRefNet_HR, general, 2048 (https://huggingface.co/ZhengPeng7/BiRefNet_HR) | 215 M (INFERRED; file size 444 MB, bf16-like); ~4.6 TMAC at 2048 (INFERRED: 4× the 1024 model) | **2048** (VERIFIED, README release note: "trained on images in 2048x2048") | DIS-VD S .927 / wF .894 / HCE 881 (VERIFIED, README). Lowest HCE of the general models in the README | Highest. Swin-L at 2048 | MIT (VERIFIED, HF tag). **BLOCKED**: DIS-TR in the list. Also AIM-500 (MIT), HIM2K, PPM-100, AM-2k, Distinctions-646 (unclear) | 4.9–9.7 s (INFERRED) | **Yes**: over 5 s, and ~29× IS-Net FLOPs, over the 25× cap |
| H5 | BiRefNet_dynamic, general, 256–2304 (https://huggingface.co/ZhengPeng7/BiRefNet_dynamic) | File size equal to H4's (VERIFIED), so probably Swin-L (INFERRED) | Any size 256–2304 (VERIFIED, README) | Not extracted (UNVERIFIED) | High (as H1). Dynamic input is a plus | MIT tag (VERIFIED). Training list not extracted (UNVERIFIED) | 1.2–2.4 s at 1024 (INFERRED) | No at 1024 |
| H6 | SAM 3, facebook/sam3 (https://github.com/facebookresearch/sam3) | ~0.85 B params (INFERRED from 3.44 GB safetensors, VERIFIED size) | Not stated (UNVERIFIED) | Not checked (UNVERIFIED) | Very high. Concept or text prompting, not promptless salient-object mode (UNVERIFIED) | SAM License, 19 Nov 2025 (VERIFIED, LICENSE): royalty-free, worldwide, redistribution needs a copy of the agreement, indemnity clause, military and sanctions limits. Third-party summaries say Meta may change terms (UNVERIFIED) | Not estimated; over budget likely (INFERRED) | Yes (INFERRED) |
| H7 | DiffDIS, arXiv 2410.10105 (https://arxiv.org/abs/2410.10105) | Not checked. Diffusion U-Net | Not checked | Author-reported state of the art on DIS5K (search, UNVERIFIED) | Very high (multi-step diffusion) | UNVERIFIED (code and weights availability not checked) | Not estimated; over budget likely (INFERRED) | Yes (INFERRED) |

**Excluded, with reasons.**
- **RMBG-2.0:** CC BY-NC, with a paid commercial agreement (VERIFIED, section 4 and the BRIA model card).
- **BiRefNet-V2 S+ (DINOv3):** no general-use weights and no ONNX, plus DINOv3 terms (VERIFIED, section 3).
- **SAM 2.1 Hiera-T:** Apache-2.0 (VERIFIED, HF tag, https://huggingface.co/facebook/sam2.1-hiera-tiny), about 39 M params (INFERRED from the 156 MB file). Prompt-based (points or boxes). A tap-to-select workflow would be a new UI, so it needs your approval first (your escape-hatch rule).
- **SAM2-UNeXT** (https://github.com/WZH0120/SAM2-UNeXT): Apache-2.0 code (VERIFIED, GitHub API). Training data not checked (UNVERIFIED).
- **MatAnyone:** S-Lab License 1.0, non-commercial (VERIFIED, https://github.com/pq-yang/MatAnyone/blob/main/LICENSE).
- **PixelMatte** (https://huggingface.co/WhiteYC/PixelMatte): Apache-2.0 tag (VERIFIED), but a pixel-space diffusion transformer and a trimap-style example (INFERRED over budget).
- **FCLM** (arXiv 2601.12080): no licence found (UNVERIFIED).

**Recommendations, medium and heavy.**
- **Medium: InSPyReNet-SwinB, DUTS-TR checkpoint (M1).** It has the best verified HR edge numbers among candidates without DIS5K, with MIT code. Blockers: the DUTS terms are unknown, the estimate is 2.4–5 s against a ~1 s target, and Swin-B conversion is risky. A cheaper variant is to drop to two scales (384 and 1024), which I expect to cut time by roughly a third (INFERRED, to be measured).
- **Medium runner-up: InSPyReNet-Res2Net50 (M2).** Conv-only, so likely easier to convert and faster. It is weaker (DUTS-TE Fmax .892 against .927) and the paper says not to use it at HR.
- **Heavy: BiRefNet general Swin-L at 1024 (H1).** Best-documented general model at ≤25× cost (7× IS-Net FLOPs, 4.9× params). Blocked by DIS5K, and conversion needs the same DCN and Swin work that failed on the phone.
- **Heavy runner-up: BEN2 Base (H2).** It has the best verified DIS-VD edge numbers, and an official ONNX exists, which lowers conversion risk. It adds a proprietary training set and a paid commercial product, so it is harder to clear than H1.
- **Not recommended for the heavy slot:** BiRefNet_HR (H4). It is the most accurate verified general model, but it is over budget and over the cap. Keep it as the accuracy reference. SAM 3 and DiffDIS are over budget and unfit.
- **If DIS5K cannot be cleared,** the heavy slot has no clean candidate. Three routes: (a) ask the DIS5K authors for commercial permission, (b) train a heavy model on clean data (P3M and AIM-500 are MIT, but their image copyright is not), (c) accept InSPyReNet for both slots once DUTS is cleared.

### 13.6 Risks

- **DIS5K** blocks five of the seven strong candidates. Permission from its authors is the fastest route.
- **DUTS** is the only clean-looking route, and its terms are unverified.
- **BEN2** adds a proprietary training set and a paid commercial model.
- **Conversion:** BiRefNet-style models (DCN and Swin) already failed on the owner's phone. Expect the same from any Swin-based candidate.
- **Phone times** are estimates from MACs and published FPS. None has been measured.

### 13.7 Corrections to earlier sections

- Section 2: BiRefNet lite is 231 GMAC total (VERIFIED, paper Tab. 7), not 170 GMAC conv-only. The params are 39 M (paper), not 44.6 M.

## 14. Edge refinement passes (2026-12-07)

Question: an optional refinement after pass 1 (off by default; settings Off / 2-pass / 3-pass). Pass 1 is the chosen mask model at its trained size. Pass 2 refines the edge band at full resolution, ideally with a matting model. Pass 3 is an intermediate refinement near 2048.

**Headline.** The only licence-clean option for general subjects is a no-model refinement. The one model option that is licence-clean (MODNet) only handles portraits. Every strong general matting model is either trained on Adobe data (non-commercial) or on unclear data.

### 14.1 Candidates

| Rank | Model | Params / FLOPs | Trained size or crop | Key metrics | Conversion risk | Licence verdict | Est. phone time per 512² crop | Over budget? |
|---|---|---|---|---|---|---|---|---|
| P1 | **MODNet**, trimap-free portrait (https://github.com/ZHKKKe/MODNet) | 6.5 M (section 11) | 512² input, alpha out (VERIFIED, LiteRT port card) | Not measured here. Paper reports PPM-100 and Adobe results (VERIFIED, https://arxiv.org/pdf/2011.11961) | Medium. A community LiteRT port exists (https://huggingface.co/litert-community/MODNet-LiteRT, 26 MB, litert-torch, GPU): it needed an InstanceNorm patch (fp16 overflow on Mali) and an SE-block change (VERIFIED, card). Its device numbers are self-reported (UNVERIFIED) | **Code and weights Apache-2.0** (VERIFIED, README). Training data: the authors' own set of ~2,600 half-body and ~400 full-body portraits (VERIFIED, paper). SPS is used as pretraining for some baselines in the paper (VERIFIED), not confirmed for MODNet. Licence of the own set and of SPS **UNVERIFIED** | 79 ms (self-reported, Pixel 8a GPU, UNVERIFIED) | 50 MP: yes, when all crops run (INFERRED, see 14.3) |
| P2 | ViTMatte-S, trimap-based (https://github.com/hustvl/ViTMatte) | ViT-S, ~25 M (UNVERIFIED) | Composition-1k and Distinctions-646 | Composition-1k SAD 21.46, MSE 3.3; Distinctions-646 SAD 21.22, MSE 2.1 (VERIFIED, README) | Medium. ViT with a conv neck and detail-capture module | **MIT code** (VERIFIED). **BLOCKED**: Composition-1k is Adobe data, non-commercial (FBA README, above; a third-party card says the same) | ~75 ms (INFERRED from ~45 GMAC per crop) | No at 12 MP; yes at 50 MP (INFERRED) |
| P3 | ViTMatte-B | ~90 M (UNVERIFIED) | as P2 | Composition-1k SAD 20.33, MSE 3.0; Distinctions-646 SAD 17.05, MSE 1.5 (VERIFIED, README) | Medium | As P2: **BLOCKED** | ~250 ms (INFERRED) | Yes at 12 MP (INFERRED) |
| P4 | FBA Matting (https://github.com/MarcoForte/FBA_Matting) | 139 MB file (VERIFIED) | Adobe data | Composition-1k SAD 26.4, MSE 5.4 (VERIFIED, README) | Medium | MIT code, but **Adobe non-commercial** weights (VERIFIED, README) → **BLOCKED** | Not estimated | — |
| P5 | BiRefNet_HR-matting, 2048 (https://huggingface.co/ZhengPeng7/BiRefNet_HR-matting) | ~215 M (INFERRED) | 2048 (VERIFIED, README) | Not extracted (UNVERIFIED) | Highest, as H4 | MIT tag (VERIFIED). Data includes Distinctions-646, AM-2k, PPM-100 and HIM2K (UNCLEAR); the 1024 matting list has AIM-500 and P3M, both MIT (VERIFIED, README). **Unclear** | Over budget at full-frame. Poor fit for 512 crops (trained at 2048) (INFERRED) | Yes |
| P6 | BEN2 refiner | Part of BEN2 (13.5) | 1024 | BEN2 Base+Refiner Fβω .896 (VERIFIED) | Medium (no published ONNX for the refiner) | **BLOCKED** (DIS5K) | Not estimated | — |
| P7 | Background Matting V2 (https://github.com/PeterL1n/BackgroundMattingV2) | — | — | — | — | — | MIT code (VERIFIED) but needs a background photo, so it does not fit our workflow | Excluded: changes the input workflow (your escape-hatch rule) |
| P8 | MatAnyone | — | — | — | — | — | S-Lab License 1.0, non-commercial (VERIFIED, LICENSE) | **Excluded** |
| P9 | CascadePSP, mask refinement (https://github.com/hkchengrex/CascadePSP) | Not checked | 1024, multi-scale | Not checked (UNVERIFIED) | Not checked | MIT code (VERIFIED, GitHub API). Pretrained on the BIG dataset and relabelled PASCAL VOC (VERIFIED, README). Data terms **UNVERIFIED** | Not estimated | Not checked |
| P10 | No-model: guided filter (He et al., "Guided Image Filtering", TPAMI 2013) | ~0 | Full frame or band | Not measured here | None (algorithm; I would write it from the paper) | No weights. Patent status UNVERIFIED | 0.2–0.5 s at 12 MP, 1–2 s at 50 MP (INFERRED, CPU) | No |
| P11 | No-model: fast global sampling (Gastal and Oliveira, "Shared Sampling for Real-Time Alpha Matting", 2010) | ~0 | Band | Not measured here | None (algorithm) | No weights. Patent status UNVERIFIED | Not estimated | No |
| P12 | No-model: closed-form matting (Levin et al., 2008) on band crops | ~0 | Band | Not measured here | None (algorithm) | Patent status UNVERIFIED | Seconds per crop on CPU (INFERRED). Not viable at 12 MP | Yes (INFERRED) |

### 14.2 Matting data terms

- Adobe Deep Image Matting data (Composition-1k): non-commercial (VERIFIED, FBA README). This blocks ViTMatte and FBA. Distinctions-646 is UNCLEAR (13.3).
- AIM-500 and P3M-10k: MIT agreements, with image copyright still with the owners (VERIFIED, 13.3). A model trained only on these is MIT-licensed on the data side, but the images' copyright is unresolved.
- MODNet's and the own-set terms are UNVERIFIED.

### 14.3 Proposed design

**Pass 1.** The chosen mask model at its trained size (1024). Upsample the probability map to full resolution (bilinear, on logits then sigmoid, INFERRED).

**Band (trimap) at full resolution.** Let L be the long edge. Half-width r = round(8 × L / 1024) px (INFERRED: pass-1 boundary error is about 8 px at 1024 scale; to be calibrated on the 30-photo set). That gives r ≈ 31 px at 12 MP (4000 px) and r ≈ 64 px at 50 MP (8176 px).
- fg = erode(M > 0.95, r), bg = erode(M < 0.05, r), unknown = rest.

**Crops.** 512 × 512 at full resolution, 64 px overlap (stride 448). Only crops that touch unknown pixels run. Process them in order of unknown-pixel count, batching where the model allows. Stop at a time cap (about 3 s), and keep the pass-1 mask for any band not refined.

**Blend.** Inside the unknown band only, weight each crop's alpha by a linear ramp to its edge. Outside the band, keep pass 1.

**Pass 3 (if ever used).** Refine the band at 2048 on the long edge, then halve r for pass 2. No model is recommended for this today (see 14.4).

**Expected extra time** (INFERRED; crop counts from subject perimeter estimates of 8k to 40k px, not simulated):

| Option | Per crop | 12 MP (≈20–40 crops) | 50 MP (≈50–110 crops) | Within 5 s? |
|---|---|---|---|---|
| No-model guided filter (whole band) | — | 0.2–0.5 s | 1–2 s | Yes |
| MODNet (portraits; licence open) | 79 ms | 1.6–3.2 s | 4–8.7 s | 12 MP yes; 50 MP only with the crop cap |
| ViTMatte-S (blocked) | ~75 ms | 1.5–3 s | 3.8–8 s | Blocked anyway |
| ViTMatte-B (blocked) | ~250 ms | 5–10 s | 12–27 s | No |
| Closed-form on crops | seconds | Not viable | Not viable | No |

**Fallback** if no licence-clean matting model is accepted: guided-filter refinement inside the band (edge-aware, no training). Quality is not measured, and it should be described as edge smoothing, not matting.

### 14.4 Recommendations, passes 2 and 3

- **Pass 2, default: no-model refinement.** Guided filter first (cheapest, no licence risk). Fast global sampling only if it measures better on the 30-photo set. Closed-form only for small bands.
- **Pass 2, runner-up: MODNet, for portrait subjects only,** once the training-data terms are cleared. Apache weights, a LiteRT port exists, and it stays within 5 s at 12 MP.
- **Pass 2, not recommended:** ViTMatte and FBA (Adobe non-commercial), BiRefNet_HR-matting (unclear data, over budget), BEN2 refiner (DIS5K).
- **Pass 3, not recommended now.** Test candidates, none verified at 2048:
  1. InSPyReNet pyramid at 2048. The paper shows 1024 without HR training (VERIFIED) but not 2048.
  2. CascadePSP as a mask refiner (MIT code, data terms unverified).
  - BiRefNet_HR (2048) is over budget and blocked, so it is not a candidate here.

### 14.5 Open questions for the owner

1. **DIS5K:** will you ask the authors for commercial permission? It blocks BiRefNet, MVANet, BEN2 and BiRefNet_HR.
2. **DUTS:** check saliencydetection.net/duts. The InSPyReNet medium pick depends on it.
3. **Adobe:** is a commercial licence for Composition-1k achievable? It is the only route to ViTMatte or FBA.
4. **Own training:** would you fund training a medium or heavy model on clean data (P3M, AIM-500, your own photos)? That would be a large project.
5. **Tap-to-select (SAM 2 or 3):** a new workflow that changes the UI. I have not assumed it; please decide before I look further.
6. **Portrait-only pass 2 (MODNet):** do you want a person-specific pass, which would tie into the people model in section 11?
