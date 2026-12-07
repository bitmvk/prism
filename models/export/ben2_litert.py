"""Converts BEN2 Base (PramaLLC, MIT) to LiteRT (.tflite) files for the GPU and NPU, and checks them.

The rewrite. BEN2.py's graph has ops the LiteRT GPU delegate rejects: Swin window_partition / window_reverse and
the attention-mask add reshape to 5-D and 6-D, the qkv split is 5-D, the relative position bias is a gather, the
cyclic shift is torch.roll, and the decoder's einops rearranges (image2patches, patches2image, MCLM's quadrant
split) are 6-D. `Ben2Lite` runs the same weights through the same arithmetic with every tensor at most 4-D:
  - window partition/reverse: reshape (B*nh, ws, nw, ws*C) <-> transpose(1, 2) <-> (B*nW, ws*ws, C);
  - qkv: split on the channel axis, then (B_, N, nH, hd) -> transpose, per q/k/v;
  - relative position bias: gathered once at build time into a constant (1, nH, N, N);
  - shifted-window mask: a constant (1, nW, 1, N*N), added to the scores reshaped to (B, nW, nH, N*N);
  - torch.roll: two slices and a concat per axis;
  - image2patches / patches2image / MCLM quadrants: slices and concats;
  - nn.MultiheadAttention (1 head): explicit projections, softmax(q k^T / sqrt(E)) v, out projection;
  - adaptive_avg_pool2d (sizes always divide): avg_pool2d; sine position embeddings: constants;
  - InstanceNorm2d: explicit mean / variance / rsqrt (same eps, biased variance);
  - MCRM's nearest 2x downsample: a stride-2 slice (litert-torch lowers nearest resizes with half-pixel
    centers, which for a downsample picks the odd pixels instead of PyTorch's even ones).
fp16: every LayerNorm and InstanceNorm divides its input by NORM_SCALE first (and eps by its square). Same
value in real arithmetic; without it the squared deviations overflow fp16 (see `ranges`).
`check` runs both models on photos and reports the largest output difference. The input size is fixed at
1024x1024 (BEN2's own size), and the batch is 1.

Files written to --out (default target/models), all float32 I/O: input `image` [1,3,1024,1024] (NCHW, RGB,
x/255 then ImageNet mean/std, BEN2.py `img_transform32`), output `mask` [1,1,1024,1024], already sigmoid (BEN2's
postprocess then min-max normalises it).
  ben2-fp32.tflite   reference
  ben2-fp16.tflite   fp16 weights (GPU)
  ben2-a16w8.tflite  int16 activations, int8 weights (MediaTek NPU, docs/research/ai-mask-models.md section 5).
                     Converts and runs, but its masks are wrong (IoU ~0.3 vs PyTorch on the CPU): not shipped.
The MT6991 NPU file is ben2-fp16.tflite compiled with models/export/litert_aot_mediatek.sh.

Setup (Python 3.12, CPU torch; the venv may live under ~/.cache):
  uv venv --python 3.12 .venv-ben2 && . .venv-ben2/bin/activate
  uv pip install --index https://download.pytorch.org/whl/cpu --index-strategy unsafe-best-match \
    litert-torch==0.10.0 ai-edge-quantizer==0.10.1 torch==2.14.1 torchvision einops timm onnxruntime onnx \
    pillow safetensors opencv-python-headless
  # resolves to ai-edge-litert 2.3.0; BEN2.py itself needs einops, timm and cv2 to import

Run:
  python models/export/ben2_litert.py fetch   ben2/ photos/   # BEN2 source + weights (sha256-pinned), photos
  python models/export/ben2_litert.py check   ben2/ photos/   # rewrite vs original, fp16 activation ranges
  python models/export/ben2_litert.py convert ben2/ photos/   # fp32 + fp16, then a16w8 (~10 min calibration)
  python models/export/ben2_litert.py eval    ben2/ photos/   # IoU / MAD vs the PyTorch original, CPU times
  python models/export/ben2_litert.py eval    ben2/ photos/ --gpu   # the same on this machine's GPU (WebGPU)
Run one at a time: fp32 conversion and eval each take several GB.
Photos are COCO val2017 (models/export/isnet_litert_photos.json). Study: docs/research/ai-mask-models.md, section 8.
"""
import argparse, glob, hashlib, importlib.util, json, math, os, sys, time, urllib.request
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import isnet_litert as il  # noqa: E402  (photo list, fetch, flatbuffer helpers)

REV = "e48a20765fb421d19dcdb0bf3cc61e802ca5ec8f"  # huggingface.co/PramaLLC/BEN2 commit
FILES = {  # name -> sha256 at REV
    "BEN2.py": "16e6132faefc112ea97072b93df40c847a33aad7c04a2e578b417e9ebb6094a7",
    "model.safetensors": "ea8b7907176a09667c86343dc7d00de6a6d871076cb90bb5f753618fd6fb3ebb",
}
ONNX = ("BEN2_Base.onnx", "22cea62108ff53b7ccc20f7a008bf30494228d84b1687f29ecbe76936a998101")  # optional cross-check
SIZE = 1024
MEAN, STD = [0.485, 0.456, 0.406], [0.229, 0.224, 0.225]
SIGNATURE = "serving_default"
# Every LayerNorm / InstanceNorm runs on x / NORM_SCALE (eps / NORM_SCALE^2): exact in real arithmetic, and keeps
# fp16 squared deviations finite. Largest |x - mean| seen: 2954 (upsample1's InstanceNorm), ~970 (Swin stage 3).
NORM_SCALE = 32.0
PROBE = None  # `ranges` sets a list here to record every norm's input


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 24), b""):
            h.update(b)
    return h.hexdigest()


def load_photo(path):
    """Photo -> input [1,3,1024,1024], as BEN2.py's inference(): Lanczos squash to 1024x1024, /255, ImageNet norm."""
    from PIL import Image
    im = Image.open(path).convert("RGB").resize((SIZE, SIZE), Image.LANCZOS)
    x = np.asarray(im, np.float32) / 255.0
    return ((x - MEAN) / STD).astype(np.float32).transpose(2, 0, 1)[None].copy()


def eval_files(photo_dir, n=None):
    return il.photo_files(photo_dir, [e["id"] for e in il.PHOTOS["eval"]][:n])


# ---------------------------------------------------------------- fetch

def fetch(a):
    os.makedirs(a.ben2, exist_ok=True)
    files = dict(FILES, **({ONNX[0]: ONNX[1]} if a.onnx else {}))
    for name, want in files.items():
        p = os.path.join(a.ben2, name)
        if not os.path.exists(p) or sha256(p) != want:
            print("downloading", name, flush=True)
            urllib.request.urlretrieve(f"https://huggingface.co/PramaLLC/BEN2/resolve/{REV}/{name}", p)
        assert sha256(p) == want, f"{name}: sha256 mismatch"
    il.fetch(argparse.Namespace(photo_dir=a.photo_dir))


# ---------------------------------------------------------------- models

def original(ben2_dir):
    """BEN2.py's BEN_Base with the pinned weights, in eval mode (fp32, CPU)."""
    import torch, safetensors.torch
    for name, want in FILES.items():
        assert sha256(os.path.join(ben2_dir, name)) == want, f"{name}: sha256 mismatch, run fetch"
    spec = importlib.util.spec_from_file_location("BEN2", os.path.join(ben2_dir, "BEN2.py"))
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    m = mod.BEN_Base()
    m.load_state_dict(safetensors.torch.load_file(os.path.join(ben2_dir, "model.safetensors")), strict=True)
    return m.eval(), mod


def build_lite(ben2_dir):
    import torch
    m, mod = original(ben2_dir)
    return _lite_class()(m, mod).eval()


def _lite_class():
    import torch
    import torch.nn as nn
    import torch.nn.functional as F

    def roll(x, s, dim):
        """torch.roll(x, s, dim) for a static shift, as two slices and a concat."""
        n = x.shape[dim]
        s %= n
        return x if s == 0 else torch.cat([x.narrow(dim, n - s, s), x.narrow(dim, 0, n - s)], dim)

    def partition(x, ws):
        """(B, H, W, C) -> (B*nW, ws*ws, C), windows in BEN2.py's order, never above 4-D."""
        B, H, W, C = x.shape
        x = x.reshape(B * (H // ws), ws, W // ws, ws * C).transpose(1, 2)
        return x.reshape(-1, ws * ws, C)

    def reverse(x, ws, B, H, W):
        """partition's inverse: (B*nW, ws*ws, C) -> (B, H, W, C)."""
        C = x.shape[-1]
        x = x.reshape(B * (H // ws), W // ws, ws, ws * C).transpose(1, 2)
        return x.reshape(B, H, W, C)

    def quadrants(x):
        """image2patches: (1, C, 2h, 2w) -> (4, C, h, w), order top-left, top-right, bottom-left, bottom-right."""
        h, w = x.shape[2] // 2, x.shape[3] // 2
        return torch.cat([x[:, :, :h, :w], x[:, :, :h, w:], x[:, :, h:, :w], x[:, :, h:, w:]], 0)

    def unquadrants(x):
        """patches2image: (4, C, h, w) -> (1, C, 2h, 2w)."""
        return torch.cat([torch.cat([x[0:1], x[1:2]], 3), torch.cat([x[2:3], x[3:4]], 3)], 2)

    def tokens(x):
        """(B, C, h, w) -> (B, h*w, C)."""
        return x.flatten(2).transpose(1, 2)

    def normalize(x, dims, eps, s):
        """(x - mean) / sqrt(var + eps) over `dims`, computed on x / s with eps / s^2: the same value, but the
        squared deviations stay inside fp16 (max 65504) where |x - mean| reaches the thousands."""
        if PROBE is not None:
            d = x - x.mean(dims, keepdim=True)
            PROBE.append(("IN" if dims == (2, 3) else "LN", tuple(x.shape), float(d.abs().max()),
                          float((d * d).mean(dims).max())))
        x = x * (1 / s)
        d = x - x.mean(dims, keepdim=True)
        return d * torch.rsqrt((d * d).mean(dims, keepdim=True) + eps / (s * s))

    def ln(mod, x, s):
        """nn.LayerNorm over the last axis."""
        return normalize(x, -1, mod.eps, s) * mod.weight + mod.bias

    def cbr(seq, x, s):
        """make_cbr / make_cbg: conv, InstanceNorm2d (affine=False, eps 1e-5, biased variance), GELU."""
        return seq[2](normalize(seq[0](x), (2, 3), 1e-5, s))

    class Attn1(nn.Module):
        """nn.MultiheadAttention with one head, batch-first 3-D tensors (eval: no dropout)."""

        def __init__(self, mha):
            super().__init__()
            E = mha.embed_dim
            assert mha.num_heads == 1 and mha._qkv_same_embed_dim
            self.q, self.k, self.v = (nn.Linear(E, E) for _ in range(3))
            for i, lin in enumerate((self.q, self.k, self.v)):
                lin.weight.data = mha.in_proj_weight.data[i * E:(i + 1) * E].clone()
                lin.bias.data = mha.in_proj_bias.data[i * E:(i + 1) * E].clone()
            self.out = mha.out_proj
            self.scale = 1 / math.sqrt(E)

        def forward(self, q, k, v):
            a = torch.softmax((self.q(q) * self.scale) @ self.k(k).transpose(1, 2), -1)
            return self.out(a @ self.v(v))

    class Ben2Lite(nn.Module):
        """BEN_Base.forward for one 1024x1024 image, every tensor at most 4-D. Shares the original's weights."""

        def __init__(self, m, mod, norm_scale=NORM_SCALE):
            super().__init__()
            self.m = m
            self.s = norm_scale
            bb = m.backbone
            # per stage: (H, W, padded H, padded W) of the token grid; 512x512 backbone input, patch 4
            self.grid, h = [], SIZE // 2 // 4
            for layer in bb.layers:
                ws = layer.window_size
                hp = math.ceil(h / ws) * ws
                self.grid.append((h, h, hp, hp))
                h = (h + 1) // 2
            for i, layer in enumerate(bb.layers):
                H, W, Hp, Wp = self.grid[i]
                ws, s = layer.window_size, layer.shift_size
                # shifted-window mask, built as BasicLayer.forward does, laid out (1, nW, 1, N*N)
                img = torch.zeros((1, Hp, Wp, 1))
                cnt = 0
                for hs in (slice(0, -ws), slice(-ws, -s), slice(-s, None)):
                    for wsl in (slice(0, -ws), slice(-ws, -s), slice(-s, None)):
                        img[:, hs, wsl, :] = cnt
                        cnt += 1
                mw = mod.window_partition(img, ws).view(-1, ws * ws)
                mask = mw.unsqueeze(1) - mw.unsqueeze(2)
                mask = mask.masked_fill(mask != 0, -100.0).masked_fill(mask == 0, 0.0)
                self.register_buffer(f"mask{i}", mask.reshape(1, -1, 1, ws ** 4).contiguous())
                for j, blk in enumerate(layer.blocks):
                    a = blk.attn
                    N = ws * ws
                    bias = a.relative_position_bias_table[a.relative_position_index.view(-1)].view(N, N, -1)
                    self.register_buffer(f"bias{i}_{j}", bias.permute(2, 0, 1).unsqueeze(0).contiguous().detach())
            self.mclm_attn = nn.ModuleList(Attn1(x) for x in m.multifieldcrossatt.attention)
            self.mcrm_attn = nn.ModuleList(nn.ModuleList(Attn1(x) for x in d.attention)
                                      for d in (m.dec_blk1, m.dec_blk2, m.dec_blk3, m.dec_blk4))
            # MCLM position embeddings (constants: they depend on shapes only)
            pe, h = m.multifieldcrossatt.positional_encoding, self.grid[-1][0]
            self.register_buffer("g_pos", tokens(pe(1, h, h)))
            self.register_buffer("p_pos", torch.cat(
                [tokens(pe(1, round(h / r), round(h / r))) for r in m.multifieldcrossatt.pool_ratios], 1))

        # ---- Swin backbone

        def window_attention(self, a, x, bias, mask, B):
            B_, N, C = x.shape
            nH = a.num_heads
            q, k, v = a.qkv(x).split(C, -1)
            q = (q * a.scale).reshape(B_, N, nH, C // nH).transpose(1, 2)
            k = k.reshape(B_, N, nH, C // nH).permute(0, 2, 3, 1)
            v = v.reshape(B_, N, nH, C // nH).transpose(1, 2)
            attn = q @ k + bias
            if mask is not None:
                attn = (attn.reshape(B, mask.shape[1], nH, N * N) + mask).reshape(B_, nH, N, N)
            x = torch.softmax(attn, -1) @ v
            return a.proj(x.transpose(1, 2).reshape(B_, N, C))

        def swin_block(self, blk, x, grid, bias, mask):
            B, L, C = x.shape
            H, W, Hp, Wp = grid
            ws, s = blk.window_size, blk.shift_size
            y = ln(blk.norm1, x, self.s).reshape(B, H, W, C)
            if Hp > H or Wp > W:
                y = F.pad(y, (0, 0, 0, Wp - W, 0, Hp - H))
            if s:
                y = roll(roll(y, -s, 1), -s, 2)
            y = self.window_attention(blk.attn, partition(y, ws), bias, mask if s else None, B)
            y = reverse(y, ws, B, Hp, Wp)
            if s:
                y = roll(roll(y, s, 1), s, 2)
            if Hp > H or Wp > W:
                y = y[:, :H, :W, :]
            x = x + y.reshape(B, L, C)
            return x + blk.mlp(ln(blk.norm2, x, self.s))

        def backbone(self, x):
            bb = self.m.backbone
            x = bb.patch_embed.proj(x)
            B, C, h, w = x.shape
            x = ln(bb.patch_embed.norm, tokens(x), self.s)
            outs = [x.transpose(1, 2).reshape(B, C, h, w)]
            for i, layer in enumerate(bb.layers):
                H, W = self.grid[i][:2]
                for j, blk in enumerate(layer.blocks):
                    x = self.swin_block(blk, x, self.grid[i], getattr(self, f"bias{i}_{j}"), getattr(self, f"mask{i}"))
                y = ln(getattr(bb, f"norm{i}"), x, self.s)
                outs.append(y.reshape(B, H, W, -1).permute(0, 3, 1, 2))
                if layer.downsample is not None:
                    d = layer.downsample
                    x = x.reshape(B, H, W, -1)
                    x = torch.cat([x[:, 0::2, 0::2], x[:, 1::2, 0::2], x[:, 0::2, 1::2], x[:, 1::2, 1::2]], -1)
                    x = d.reduction(ln(d.norm, x.reshape(B, (H // 2) * (W // 2), -1), self.s))
            return outs

        # ---- decoder

        def mclm(self, l, g):
            """MCLM: l (4, C, h, w) local patches, g (1, C, h, w) global -> (5, C, h, w)."""
            mm = self.m.multifieldcrossatt
            _, C, h, w = l.shape
            big = unquadrants(l)
            pools = torch.cat([tokens(F.avg_pool2d(big, 2 * r)) for r in mm.pool_ratios], 1)
            gt = tokens(g)
            gt = gt + self.mclm_attn[0](gt + self.g_pos, pools + self.p_pos, pools)
            gt = ln(mm.norm1, gt, self.s)
            gt = ln(mm.norm2, gt + mm.linear2(F.gelu(mm.linear1(gt))), self.s)
            # each local patch attends to its quadrant of the refreshed global map
            gq = quadrants(gt.transpose(1, 2).reshape(1, C, h, w))
            lt = tokens(l)
            out = torch.cat([self.mclm_attn[i + 1](lt[i:i + 1], tokens(gq[i:i + 1]), tokens(gq[i:i + 1])) for i in range(4)], 0)
            lt = ln(mm.norm1, lt + out, self.s)
            lt = ln(mm.norm2, lt + mm.linear4(F.gelu(mm.linear3(lt))), self.s)
            return torch.cat([lt, gt], 0).transpose(1, 2).reshape(5, C, h, w)

        def mcrm(self, d, attn, x):
            """MCRM: x (5, C, h, w) -> (5, C, h, w)."""
            _, C, h, w = x.shape
            loc, glb = x[:4], x[4:]
            pg = quadrants(glb)
            tam = torch.sigmoid(d.sal_conv(glb))
            tam = F.interpolate(tam, size=(2 * h, 2 * w), mode="nearest")
            loc = loc * quadrants(tam)
            # adaptive_avg_pool2d to round(h / r) from h / 2: an exact r/2 x r/2 average (r >= 2)
            pools = torch.cat([tokens(pg if r == 2 else F.avg_pool2d(pg, r // 2)) for r in d.pool_ratios], 1)
            lt = tokens(loc)
            out = torch.cat([attn[i](lt[i:i + 1], pools[i:i + 1], pools[i:i + 1]) for i in range(4)], 0)
            src = ln(d.norm1, lt + out, self.s)
            src = ln(d.norm2, src + d.linear4(F.gelu(d.linear3(src))), self.s)
            src = src.transpose(1, 2).reshape(4, C, h, w)
            # nearest 2x downsample = the even pixels (a stride-2 slice; TFLite's half-pixel nearest would take
            # the odd ones)
            glb = glb + unquadrants(src)[:, :, ::2, ::2]
            return torch.cat([src, glb], 0)

        def forward(self, x):
            m = self.m
            shallow = m.shallow(x)
            glb = F.interpolate(x, scale_factor=0.5, mode="bilinear")
            f0, f1, f2, f3, f4 = self.backbone(torch.cat([quadrants(x), glb], 0))
            e5 = cbr(m.output5, f4, self.s)
            e4, e3, e2, e1 = (cbr(c, f, self.s) for c, f in ((m.output4, f3), (m.output3, f2), (m.output2, f1), (m.output1, f0)))
            e5 = self.mclm(e5[:4], e5[4:])
            up = lambda a, b: F.interpolate(a, size=b.shape[-2:], mode="bilinear")
            e4 = cbr(m.conv4, self.mcrm(m.dec_blk4, self.mcrm_attn[3], e4 + up(e5, e4)), self.s)
            e3 = cbr(m.conv3, self.mcrm(m.dec_blk3, self.mcrm_attn[2], e3 + up(e4, e3)), self.s)
            e2 = cbr(m.conv2, self.mcrm(m.dec_blk2, self.mcrm_attn[1], e2 + up(e3, e2)), self.s)
            e1 = cbr(m.conv1, self.mcrm(m.dec_blk1, self.mcrm_attn[0], e1 + up(e2, e1)), self.s)
            y = unquadrants(e1[:4])
            y = y + up(e1[4:], y)
            hd = m.insmask_head
            y = hd[6](hd[5](normalize(hd[3](hd[2](normalize(hd[0](y), (2, 3), 1e-5, self.s))), (2, 3), 1e-5, self.s)))
            y = y + up(shallow, y)
            y = cbr(m.upsample1, F.interpolate(y, scale_factor=2.0, mode="nearest"), self.s)
            y = F.interpolate(y + up(shallow, y), scale_factor=2.0, mode="nearest")
            y = m.output(cbr(m.upsample2, y, self.s))
            return torch.sigmoid(y)

    return Ben2Lite


# ---------------------------------------------------------------- check

def check(a):
    """Original vs rewrite on photos (fp32). With --half, the rewrite also runs with fp16 weights and
    activations (a stand-in for the GPU's fp16 storage), scored by IoU / MAD against the original."""
    import copy, torch
    torch.set_num_threads(a.threads)
    m, mod = original(a.ben2)
    lite = _lite_class()(m, mod, a.norm_scale).eval()
    half = copy.deepcopy(lite).half() if a.half else None
    rows = []
    for f in eval_files(a.photo_dir, a.n):
        x = torch.from_numpy(load_photo(f))
        with torch.inference_mode():
            t = time.perf_counter(); ref = m(x); t_ref = time.perf_counter() - t
            t = time.perf_counter(); y = lite(x); t_lite = time.perf_counter() - t
            yh = half(x.half()).float() if half else None
        d = (ref - y).abs()
        rows.append(float(d.max()))
        msg = (f"{os.path.basename(f)}: max |orig - rewrite| {d.max():.2e}, mean {d.mean():.2e} "
               f"({t_ref:.1f} s / {t_lite:.1f} s)")
        if half:
            iou, mad = compare(minmax(yh.numpy()), minmax(ref.numpy()))
            msg += f"; fp16: IoU {iou:.4f}, MAD {mad:.4f}, non-finite {int((~torch.isfinite(yh)).sum())}"
        print(msg, flush=True)
    print(f"worst max abs difference: {max(rows):.2e}")


def ranges(a):
    """The fp16 risk in the norms: largest |x - mean| and variance at each LayerNorm / InstanceNorm, without and
    with the NORM_SCALE rescale. In fp16 (max 65504) the squared deviation overflows once |x - mean| > 255.
    (The GPU's MEAN accumulates in fp32, LiteRT v2.4.1 tasks/reduce.cc, so only per-element values matter.)"""
    import torch
    torch.set_num_threads(a.threads)
    global PROBE
    lite = build_lite(a.ben2)
    PROBE = []
    for fp in eval_files(a.photo_dir, a.n):
        with torch.inference_mode():
            lite(torch.from_numpy(load_photo(fp)))
    calls = len(PROBE) // max(1, len(eval_files(a.photo_dir, a.n)))
    worst = {}
    for i, (kind, shape, dev, var) in enumerate(PROBE):
        k = (i % calls, kind, shape)
        w = worst.setdefault(k, [0.0, 0.0])
        w[0], w[1] = max(w[0], dev), max(w[1], var)
    PROBE = None
    s = NORM_SCALE
    print(f"{'#':>4} {'norm':4} {'shape':24} {'max|x-mean|':>12} {'max var':>12} {'max (x-mean)^2 / s^2':>22}")
    for (i, kind, shape), (dev, var) in sorted(worst.items(), key=lambda kv: -kv[1][0]):
        flag = "  overflows without rescale" if dev * dev > 65504 else ""
        print(f"{i:4d} {kind:4} {str(shape):24} {dev:12.1f} {var:12.1f} {dev * dev / (s * s):22.1f}{flag}")


# ---------------------------------------------------------------- convert

def convert(a):
    os.makedirs(a.out, exist_ok=True)
    os.makedirs(a.work, exist_ok=True)
    fp32 = os.path.join(a.out, "ben2-fp32.tflite")
    if "fp32" in a.files or not os.path.exists(fp32):
        import torch, litert_torch
        lite = build_lite(a.ben2)
        x = torch.from_numpy(load_photo(eval_files(a.photo_dir, 1)[0]))
        edge = litert_torch.convert(lite, (x,))
        tmp = os.path.join(a.work, "ben2-raw.tflite")
        edge.export(tmp)
        rename_io(tmp, fp32)
        print("wrote", fp32, os.path.getsize(fp32), flush=True)
    from ai_edge_quantizer import calibrator, quantizer, recipe_manager, qtyping
    if "fp16" in a.files:
        rm = recipe_manager.RecipeManager()
        rm.add_weight_only_config(regex=".*", operation_name=qtyping.TFLOperationName.ALL_SUPPORTED, num_bits=16,
                                  algorithm_key="float_casting")
        write_quantized(quantizer.Quantizer(fp32, rm.get_quantization_recipe()), None, a, "ben2-fp16.tflite")
    if "a16w8" in a.files:
        import pickle
        q = quantizer.Quantizer(fp32, a16w8_recipe())
        cache = os.path.join(a.work, f"ben2-calib-{a.calib}.pkl")  # min/max per tensor of ben2-fp32.tflite
        if os.path.exists(cache) and os.path.getmtime(cache) > os.path.getmtime(fp32):
            cal = pickle.load(open(cache, "rb"))
        else:
            files = il.photo_files(a.photo_dir, il.PHOTOS["calib"][:a.calib])
            # Profiler-based: min/max tracked in C++ while the graph runs. The default mode keeps every intermediate
            # tensor alive, ~55 GB per 1024x1024 run for BEN2, which does not fit in 31 GB of RAM.
            cal = q.calibrate({SIGNATURE: Photos(files)}, num_threads=a.threads,
                              mode=calibrator.CalibrationMode.CALIBRATION_PROFILER_BASED)
            pickle.dump(cal, open(cache, "wb"))
        write_quantized(q, cal, a, "ben2-a16w8.tflite")


class Photos:
    """Calibration inputs, loaded one at a time."""
    def __init__(self, files): self.files = files
    def __len__(self): return len(self.files)
    def __iter__(self): return ({"image": load_photo(f)} for f in self.files)


A16W8_FLOAT = ("RSQRT",)  # ops a16w8 leaves in float (also floating MEAN and SUB, the rest of the norms, did not help)


def a16w8_recipe():
    """isnet_npu.py's a16w8: int16 symmetric activations, per-channel int8 weights, float I/O. RSQRT stays float:
    a norm's variance tensor spans near-dead channels (variance ~eps) to the largest, its int16 scale rounds the
    small ones to 0, and the int16 RSQRT kernel fails on 0 ("Rsqrt is only defined for positive values")."""
    t = lambda bits, sym, gran: {"num_bits": bits, "symmetric": sym, "granularity": gran, "dtype": "INT"}
    r = [{"regex": ".*", "operation": "*", "algorithm_key": "min_max_uniform_quantize",
          "op_config": {"activation_tensor_config": t(16, True, "TENSORWISE"),
                        "weight_tensor_config": t(8, True, "CHANNELWISE"), "compute_precision": "INTEGER",
                        "explicit_dequantize": False, "skip_checks": False, "min_weight_elements": 0}}]
    return r + [{"regex": ".*", "operation": op, "algorithm_key": "no_quantize"} for op in ("INPUT", "OUTPUT") + A16W8_FLOAT]


def write_quantized(q, cal, a, name):
    tmp = os.path.join(a.work, name)
    q.quantize(cal, enable_progress_bar=False, enable_progress_report=False).export_model(tmp, overwrite=True)
    rename_io(tmp, os.path.join(a.out, name))
    print("wrote", name, os.path.getsize(os.path.join(a.out, name)), "bytes", flush=True)


def rename_io(src, dst):
    """Names the input `image` and the output `mask` (tensor and signature), and inlines the quantizer's external
    buffers so the file is self-contained."""
    import flatbuffers
    from ai_edge_litert import schema_py_generated as S
    buf = bytearray(open(src, "rb").read())
    m = S.ModelT.InitFromObj(S.Model.GetRootAsModel(buf, 0))
    for b in m.buffers:
        if b.size:
            b.data = np.frombuffer(buf, np.uint8, int(b.size), int(b.offset))
            b.offset = b.size = 0
    g = m.subgraphs[0]
    assert len(g.inputs) == 1 and len(g.outputs) == 1
    g.tensors[g.inputs[0]].name, g.tensors[g.outputs[0]].name = b"image", b"mask"
    for sig in m.signatureDefs or []:
        sig.signatureKey = SIGNATURE.encode()
        for t in sig.inputs:
            t.name = b"image"
        for t in sig.outputs:
            t.name = b"mask"
    b = flatbuffers.Builder(1 << 20)
    b.Finish(m.Pack(b), b"TFL3")
    open(dst, "wb").write(b.Output())


# ---------------------------------------------------------------- eval

def minmax(y):
    y = y.reshape(SIZE, SIZE).astype(np.float32)
    return (y - y.min()) / max(float(y.max() - y.min()), 1e-9)


def compare(y, ref):
    a, b = y >= 0.5, ref >= 0.5
    return float((a & b).sum() / max((a | b).sum(), 1)), float(np.abs(y - ref).mean())


def references(a, files):
    """BEN2.py's BEN_Base (PyTorch, fp32, CPU), min-max normalised as its postprocess does. Cached."""
    cache = os.path.join(a.work, "ben2-ref.npz")
    if os.path.exists(cache):
        d = np.load(cache)
        if list(d["files"]) == [os.path.basename(f) for f in files]:
            return list(d["refs"]), float(d["t"])
    import torch
    torch.set_num_threads(a.threads)
    m, _ = original(a.ben2)
    refs, ts = [], []
    for f in files:
        x = torch.from_numpy(load_photo(f))
        t = time.perf_counter()
        with torch.inference_mode():
            y = m(x).numpy()
        ts.append(time.perf_counter() - t)
        refs.append(minmax(y))
    os.makedirs(a.work, exist_ok=True)
    np.savez(cache, files=[os.path.basename(f) for f in files], refs=np.stack(refs), t=np.median(ts))
    return refs, float(np.median(ts))


def run_tflite(path, files, refs, threads):
    from ai_edge_litert.interpreter import Interpreter
    it = Interpreter(model_path=path, num_threads=threads)
    it.allocate_tensors()
    i, o = it.get_input_details()[0], it.get_output_details()[0]
    ious, maes, ts = [], [], []
    for f, ref in zip(files, refs):
        it.set_tensor(i["index"], load_photo(f))
        t = time.perf_counter()
        it.invoke()
        ts.append(time.perf_counter() - t)
        iou, mae = compare(minmax(it.get_tensor(o["index"])), ref)
        ious.append(iou); maes.append(mae)
    return ious, maes, ts


def run_gpu(path, files, refs, threads):
    """As run_tflite, on this machine's GPU: LiteRT's CompiledModel, GPU only (no CPU fallback). The desktop wheel's
    GPU accelerator is WebGPU, not the phone's OpenCL delegate, so this checks op coverage and fp16-ish arithmetic,
    not phone speed."""
    from ai_edge_litert.compiled_model import CompiledModel
    from ai_edge_litert.hardware_accelerator import HardwareAccelerator
    m = CompiledModel.from_file(path, hardware_accel=HardwareAccelerator.GPU)
    print(f"{os.path.basename(path)}: fully accelerated on the GPU: {m.is_fully_accelerated()}", flush=True)
    ins, outs = m.create_input_buffers(0), m.create_output_buffers(0)
    ious, maes, ts = [], [], []
    for f, ref in zip(files, refs):
        ins[0].write(load_photo(f))
        t = time.perf_counter()
        m.run_by_index(0, ins, outs)
        y = outs[0].read(SIZE * SIZE, np.float32)  # read waits for the GPU
        ts.append(time.perf_counter() - t)
        iou, mae = compare(minmax(y), ref)
        ious.append(iou); maes.append(mae)
    return ious, maes, ts


def run_onnx(path, files, refs, threads):
    import onnxruntime as ort
    so = ort.SessionOptions()
    so.intra_op_num_threads = threads
    s = ort.InferenceSession(path, so, providers=["CPUExecutionProvider"])
    name = s.get_inputs()[0].name
    ious, maes, ts = [], [], []
    for f, ref in zip(files, refs):
        x = load_photo(f)
        t = time.perf_counter()
        y = s.run(None, {name: x})[0]
        ts.append(time.perf_counter() - t)
        iou, mae = compare(minmax(y), ref)
        ious.append(iou); maes.append(mae)
    return ious, maes, ts


def evaluate(a):
    files = eval_files(a.photo_dir, a.n)
    refs, t_ref = references(a, files)
    print(f"PyTorch reference (BEN2.py, fp32): {t_ref:.2f} s per run, {a.threads} threads", flush=True)
    rows = []
    paths = a.models or sorted(glob.glob(os.path.join(a.out, "ben2-*.tflite")))
    onnx = os.path.join(a.ben2, ONNX[0])
    if not a.models and os.path.exists(onnx):
        paths = [onnx] + paths
    for p in paths:
        n = len(files) if "a16w8" not in p else min(len(files), a.n_slow)
        run = run_onnx if p.endswith(".onnx") else run_gpu if a.gpu else run_tflite
        ious, maes, ts = run(p, files[:n], refs[:n], a.threads)
        w = int(np.argmin(ious))
        r = dict(file=os.path.basename(p), bytes=os.path.getsize(p), photos=n, mean_iou=float(np.mean(ious)),
                 worst_iou=ious[w], worst_photo=os.path.basename(files[w])[:12], mad=float(np.mean(maes)),
                 worst_mad=max(maes), s_per_run=float(np.median(ts[1:] if n > 1 else ts)),
                 device="gpu" if a.gpu and not p.endswith(".onnx") else f"cpu, {a.threads} threads")
        rows.append(r)
        print(json.dumps(r), flush=True)
    print("| file | MB | photos | mean IoU | worst IoU (photo) | MAD | worst MAD | s/run |\n|---|---|---|---|---|---|---|---|")
    for r in rows:
        print(f"| {r['file']} | {r['bytes'] / 1e6:.1f} | {r['photos']} | {r['mean_iou']:.4f} | {r['worst_iou']:.4f} "
              f"({r['worst_photo']}) | {r['mad']:.4f} | {r['worst_mad']:.4f} | {r['s_per_run']:.2f} |")
    json.dump(rows, open(os.path.join(a.out, "ben2-eval-gpu.json" if a.gpu else "ben2-eval.json"), "w"), indent=1)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(required=True)
    for name, fn in (("fetch", fetch), ("check", check), ("ranges", ranges), ("convert", convert), ("eval", evaluate)):
        p = sub.add_parser(name)
        p.add_argument("ben2", help="folder for BEN2.py and the weights")
        p.add_argument("photo_dir")
        p.add_argument("--out", default="target/models")
        p.add_argument("--work", default="target/models/.work", help="scratch dir for intermediate files")
        p.add_argument("--threads", type=int, default=4)
        p.add_argument("-n", type=int, default=None, help="use the first n eval photos")
        p.set_defaults(fn=fn)
        if name == "check":
            p.add_argument("--half", action="store_true", help="also run the rewrite in fp16")
            p.add_argument("--norm-scale", type=float, default=NORM_SCALE)
        if name == "fetch":
            p.add_argument("--onnx", action="store_true", help="also fetch the official ONNX (cross-check)")
        if name == "convert":
            p.add_argument("--files", nargs="+", default=["fp32", "fp16", "a16w8"])
            p.add_argument("--calib", type=int, default=32, help="calibration photos for a16w8")
        if name == "eval":
            p.add_argument("--models", nargs="*", help="files to evaluate (default: ONNX + every ben2-*.tflite)")
            p.add_argument("--n-slow", type=int, default=3, help="photos for a16w8 (int16 is slow on the CPU)")
            p.add_argument("--gpu", action="store_true", help="run the .tflite files on this machine's GPU")
    a = ap.parse_args()
    a.fn(a)
