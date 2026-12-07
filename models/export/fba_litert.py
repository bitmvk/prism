"""Converts FBA Matting (Forte & Pitié, MIT code, research-only weights) to LiteRT (.tflite) tile models, and checks them.

FBA refines a coarse subject mask: given the photo and a trimap (sure foreground, sure background, unknown band), it
predicts alpha and the foreground colour in the band. Prism runs it on fixed-size tiles along the band of the
coarse IS-Net or BEN2 mask (docs/research/ai-mask-models.md, section 9).

The rewrite (`FbaLite`, same weights, same arithmetic, every tensor at most 4-D, all inputs at one fixed size):
  - weight standardisation: FBA's `layers_WS.Conv2d` standardises its weights in place on `.eval()`; the export
    copies the weights after that, so the files hold the standardised weights;
  - GroupNorm(32): explicit mean / variance / rsqrt in NHWC, group statistics from a mean over H and then a small
    (1, W, 32, C/32) view (`cg`): no TRANSPOSE after conversion (the NCHW view (1, 32, C/32*H, W) costs 2 per norm,
    119 in all) and no axis above the NPU's 65535. GroupNorm ignores the scale of its input, so the conv before a GroupNorm in GN_SHIFT has its weights and bias divided by 2^shift, and
    the norm's eps by 4^shift: same value in real arithmetic, and the conv outputs (up to ~37000) and the squared
    deviations (up to ~1.4e9) stay inside fp16's 65504 (see `ranges`);
  - max pool: no indices (FBA returns them but never uses them; its MaxUnpool is dead code);
  - PPM adaptive average pools (1, 2, 3, 6 bins; 3 and 6 don't divide the 1/8 grid): per-axis slices and means,
    exact for any size;
  - clamp(x, 0, 1) as 1 - relu(1 - relu(x)): clamp lowers to RELU_0_TO_1, which the 2.3.0 GPU delegate rejects;
  - inputs: the app gives the RGB tile (0..1) and the two distance maps; the graph does the rest: the two-channel
    trimap (distance 0 = sure), `trimap_transform`'s six Gaussians exp(-d^2 / 2 sigma^2) (sigma 6.4, 25.6, 51.2 px,
    i.e. FBA's L = 320), ImageNet normalisation, and FBA's demo post-step (alpha 0 / 1 and F = image in sure regions).

Files written to --out (default target/models), float32 I/O, NCHW, T = 512 or 1024:
  input  `image` [1,3,T,T]  RGB, 0..1
  input  `dist`  [1,2,T,T]  Euclidean distance in pixels to the nearest sure-background (channel 0) and
                            sure-foreground (channel 1) pixel, computed on the whole photo and then cropped
  output `matte` [1,4,T,T]  alpha, then foreground RGB (0..1)
  fba-T-fp32.tflite   reference
  fba-T-fp16.tflite   fp16 weights (GPU, NPU)
  fba-T-a16w8.tflite  int16 activations, int8 weights (profiler calibration), see section 9
On the NPU the app runs fba-T-fp16.tflite (or a16w8) and LiteRT compiles it on the phone (JIT); no AOT files.
models/export/litert_aot_mediatek.sh on fba-T-fp16.tflite shows what the NPU rejects (section 9).

Setup: the BEN2 venv (ben2_litert.py's header; FBA needs nothing more) at ~/.cache/prism-ben2/venv.
Run (one at a time, each wrapped in `systemd-run --user --scope -p MemoryMax=26G -p MemorySwapMax=0`):
  python models/export/fba_litert.py fetch   ~/.cache/prism-fba   # FBA source + weights, IS-Net ONNX, 5 hard photos (sha256-pinned)
  python models/export/fba_litert.py masks   ~/.cache/prism-fba   # coarse masks: IS-Net (ONNX Runtime) on every photo
  python models/export/fba_litert.py check   ~/.cache/prism-fba   # rewrite vs original (fp32)
  python models/export/fba_litert.py ranges  ~/.cache/prism-fba   # GroupNorm ranges -> GN_SHIFT
  python models/export/fba_litert.py refs    ~/.cache/prism-fba   # PyTorch whole-photo and tiled references, tiling error
  python models/export/fba_litert.py convert ~/.cache/prism-fba   # fp32 + fp16 per tile size (--files a16w8 --tiles 512)
  python models/export/fba_litert.py eval    ~/.cache/prism-fba [--gpu]   # files vs PyTorch in the band, times
  python models/export/fba_litert.py show    ~/.cache/prism-fba   # side-by-side PNGs for the hard photos
"""
import argparse, glob, hashlib, json, math, os, sys, time, urllib.request
import numpy as np

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import isnet_litert as il  # noqa: E402  (COCO photo list)

REV = "8dd100d760186150710510ee8d78ed916cdb17a4"  # github.com/MarcoForte/FBA_Matting
SRC = {  # path at REV -> sha256
    "networks/__init__.py": "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
    "networks/layers_WS.py": "f6dfe05af0be8e825c9d0fae850cf558962d236b60179d1e47dfb7f3095ff01c",
    "networks/models.py": "d4b01651c1566409d5db6f8019407bdc2e9e1073ff8667f970b47ff75b6658e6",
    "networks/resnet_GN_WS.py": "f3b6fd1da77c431478ca49709346dfc554736cba181f74ebb561477e87b9c8de",
    "networks/transforms.py": "a6264ec6ffe1d7ad67c7e203640065e1ffb10480e5b2243e7d1c27397f3bccad",
    "LICENSE": "f713bf946c3be45d362089a564f6707e0aa7a30a8d0c75649df5c33fb2b234d5",
}
WEIGHTS = ("1T_oiKDE_biWf2kqexMEN7ObWqtXAzbB1", "f3f8a2b6cefd7200368b6008a712468ed1debc6658693db31b0f719f658a2967")
# The hard photos (Wikimedia Commons, CC BY-SA 4.0), resized to a 2000 px long edge.
HARD = {
    "samoyed": ("9/9d/Samoyed_dog_two_year_old_female_dllu.jpg",
                "c71058fc08aa8b4b4a62b0cbb0ef6e5e78ac4427e7170c18c70313d3e37b0840"),
    "dandelion": ("d/dc/Schulterbachtal_L%C3%B6wenzahn_Samenstand-20200517-RM-111527.jpg",
                  "6424b6f7d13cacdab05f9f48782190704465ce8cc2a83e988264c66c4855a2a4"),
    "bmx": ("2/28/Dirt_jump_IMG_7609.jpg", "c62f1ab6f33550cbd1031b9285a196fd4faff1c572d069d674b370590ed169f0"),
    "tit": ("2/23/Aegithalos_caudatus_%28with_feathers_to_pad_the_nest%29%2C_Lodz_%28Poland%29.jpg",
            "12c49f3b02dc7a8652b195c186f823862c1c286df54bfa8d50fc3499834364ed"),
    "girl-dog": ("9/99/Human%E2%80%93canine_friendship_-_girl_hugging_her_dog_tightly_at_golden_hour_in_Laos.jpg",
                 "e0f2aab65913233c24f32b1c46fd21e3a9a51223889b60d6fa4a8f062106ee68"),
}
HARD_EDGE = 2000
COCO = os.path.expanduser("~/.cache/prism-ben2/photos")  # ben2_litert.py's photos (30 eval + 128 calib)
ISNET = ("isnet-general-use.onnx", "60920e99c45464f2ba57bee2ad08c919a52bbf852739e96947fbb4358c0d964a")  # coarse masks
TILES = (512, 1024)
MARGIN = {512: 64, 1024: 128}  # context each tile keeps around the part of it that is used, px (see `refs`)
MEAN, STD = [0.485, 0.456, 0.406], [0.229, 0.224, 0.225]
SIGMAS = (0.02 * 320, 0.08 * 320, 0.16 * 320)  # trimap_transform's Gaussians, L = 320
DIST_CLAMP = 512.0  # exp(-(512 / sigma)^2 / 2) is 0 for every sigma; keeps fp16 finite
SIGNATURE = "serving_default"
# GroupNorm name -> shift: the conv feeding it is divided by 2^shift. From `ranges` (35 photos, first band tile at
# 512 and 1024): shift = ceil(log2(max |x - mean| / 64)) where that exceeds 64, so (|x - mean| / 2^shift)^2 <= 4096.
GN_SHIFT = {
    "decoder.conv_up1.1": 10, "decoder.conv_up1.4": 7, "decoder.conv_up2.1": 8,
    "decoder.conv_up3.1": 9, "decoder.ppm.0.2": 2, "decoder.ppm.1.2": 2,
    "decoder.ppm.2.2": 2, "decoder.ppm.3.2": 3, "encoder.bn1": 3,
    "encoder.layer1.0.bn1": 1, "encoder.layer1.0.bn2": 2, "encoder.layer1.0.downsample.1": 2,
    "encoder.layer1.1.bn1": 1, "encoder.layer1.1.bn2": 2, "encoder.layer1.2.bn1": 1,
    "encoder.layer1.2.bn2": 1, "encoder.layer2.0.bn1": 1, "encoder.layer2.0.bn2": 2,
    "encoder.layer2.0.downsample.1": 1, "encoder.layer2.1.bn1": 2, "encoder.layer2.1.bn2": 1,
    "encoder.layer2.2.bn1": 1, "encoder.layer2.2.bn2": 1, "encoder.layer2.3.bn1": 1,
    "encoder.layer2.3.bn2": 1, "encoder.layer3.0.bn1": 2, "encoder.layer3.0.bn2": 3,
    "encoder.layer3.0.bn3": 1, "encoder.layer3.0.downsample.1": 2, "encoder.layer3.1.bn1": 2,
    "encoder.layer3.1.bn2": 2, "encoder.layer3.2.bn1": 2, "encoder.layer3.2.bn2": 2,
    "encoder.layer3.3.bn1": 2, "encoder.layer3.3.bn2": 2, "encoder.layer3.4.bn1": 2,
    "encoder.layer3.4.bn2": 2, "encoder.layer3.4.bn3": 1, "encoder.layer3.5.bn1": 2,
    "encoder.layer3.5.bn2": 3, "encoder.layer3.5.bn3": 1, "encoder.layer4.0.bn1": 2,
    "encoder.layer4.0.bn2": 4, "encoder.layer4.0.bn3": 3, "encoder.layer4.0.downsample.1": 1,
    "encoder.layer4.1.bn1": 5, "encoder.layer4.1.bn2": 3, "encoder.layer4.1.bn3": 2,
    "encoder.layer4.2.bn1": 4, "encoder.layer4.2.bn2": 4, "encoder.layer4.2.bn3": 4,
}
PROBE = None  # `ranges` sets a dict here to record each GroupNorm's largest |x - mean|


def sha256(path):
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for b in iter(lambda: f.read(1 << 24), b""):
            h.update(b)
    return h.hexdigest()


def get(url, path, tries=8):
    """Downloads url to path, sleeping and retrying on HTTP 429 (Commons rate-limits)."""
    for i in range(tries):
        try:
            req = urllib.request.Request(url, headers={"User-Agent": "prism-model-export/1.0 (research script)"})
            with urllib.request.urlopen(req, timeout=120) as r, open(path, "wb") as f:
                f.write(r.read())
            return
        except urllib.error.HTTPError as e:
            if e.code != 429 or i == tries - 1:
                raise
            print(f"HTTP 429, retrying in {20 * (i + 1)} s", flush=True)
            time.sleep(20 * (i + 1))


# ---------------------------------------------------------------- photos and trimaps

def photos(a, which="all"):
    """(name, path) of the eval photos: the 5 hard photos (2000 px) and the 30 COCO eval photos."""
    hard = [(k, os.path.join(a.cache, "photos", k + ".png")) for k in HARD]
    coco = [(os.path.basename(p)[:12], p) for p in il.photo_files(COCO, [e["id"] for e in il.PHOTOS["eval"]])]
    return {"hard": hard, "coco": coco, "all": hard + coco}[which][:a.n]


def calib_photos(n):
    return [(os.path.basename(p)[:12], p) for p in il.photo_files(COCO, il.PHOTOS["calib"][:n])]


def load_rgb(path):
    from PIL import Image
    return np.asarray(Image.open(path).convert("RGB"), np.float32) / 255.0


def coarse(a, name):
    """The coarse mask (IS-Net, min-max normalised, bilinear to the photo size), 0..1."""
    return np.load(os.path.join(a.cache, "masks", name + ".npy")).astype(np.float32)


def band_radius(h, w):
    """Unknown-band radius: 16 px at a 2000 px long edge (the CPU trial), proportional to the long edge."""
    return max(2, round(16 * max(h, w) / 2000))


def trimap(m, r):
    """The CPU trial's recipe. m: coarse mask 0..1 -> (fg, bg, unknown) bool maps."""
    import cv2
    hard = (m >= 0.5).astype(np.uint8)
    unsure = (m > 0.02) & (m < 0.98)
    k3 = np.ones((3, 3), np.uint8)
    jump = cv2.dilate(hard, k3) != cv2.erode(hard, k3)
    seed = (jump | (unsure & (hard == 0))).astype(np.uint8)
    unknown = cv2.dilate(seed, cv2.getStructuringElement(cv2.MORPH_ELLIPSE, (2 * r + 1, 2 * r + 1))) > 0
    fg = (hard > 0) & ~unknown
    bg = (hard == 0) & ~unknown
    return fg, bg, unknown


def distances(fg, bg):
    """[2,H,W] float32: exact Euclidean distance to the nearest sure-background / sure-foreground pixel (0 on it).
    This is what the app computes (on the whole photo); FBA's trimap_transform derives its Gaussians from it."""
    import cv2
    big = np.float32(1e4)  # no sure pixel of that kind in the photo
    out = []
    for sure in (bg, fg):
        out.append(cv2.distanceTransform((~sure).astype(np.uint8), cv2.DIST_L2, cv2.DIST_MASK_PRECISE)
                   if sure.any() else np.full(sure.shape, big))
    return np.stack(out).astype(np.float32)


def inputs(a, name, path):
    """(image [3,H,W], dist [2,H,W], unknown [H,W]) for one photo."""
    img = load_rgb(path).transpose(2, 0, 1).copy()
    fg, bg, unk = trimap(coarse(a, name), band_radius(*img.shape[1:]))
    return img, distances(fg, bg), unk


def pad_to(x, h, w):
    """Edge-pads [C,H,W] at the bottom and right to h x w (the app pads the same way)."""
    return np.pad(x, ((0, 0), (0, h - x.shape[1]), (0, w - x.shape[2])), mode="edge")


# ---------------------------------------------------------------- tiling

def tile_grid(length, t, m):
    """Tile starts along one axis: the first at 0, the last at length - t, spaced at most t - 2m apart."""
    if length <= t:
        return [0]
    n = math.ceil((length - t) / (t - 2 * m)) + 1
    return [round(i * (length - t) / (n - 1)) for i in range(n)]


def tiles(unknown, t, m):
    """Top-left corners of the t x t tiles that hold unknown pixels (on the photo padded to at least t x t)."""
    h, w = unknown.shape
    return [(y, x) for y in tile_grid(h, t, m) for x in tile_grid(w, t, m) if unknown[y:y + t, x:x + t].any()]


def ramp(n, m, lo, hi):
    """Blend weight along a tile axis: 0 on the outer m/2 px (pure context), linear to 1 over the next m/2 px.
    Sides on the photo border (lo / hi False) are not ramped."""
    d = np.arange(n, dtype=np.float32)
    w = np.ones(n, np.float32)
    h = m / 2
    if lo:
        w = np.minimum(w, np.clip((d - h + 1) / h, 0, 1))
    if hi:
        w = np.minimum(w, np.clip((n - 1 - d - h + 1) / h, 0, 1))
    return w


def timed(run, img, dist):
    s = time.perf_counter()
    out = run(img, dist)
    return out, time.perf_counter() - s


_POOL_RUN = None  # each pool worker's runner (see pool_runner)


def _pool_init(path):
    global _POOL_RUN
    _POOL_RUN = cpu_runner(path, 1)


def _pool_call(x):
    return timed(_POOL_RUN, *x)


def pool_runner(path, workers):
    """For slow files (int16 runs on one core): a process pool, one 1-thread interpreter per worker, tiles in
    parallel. Its `.map` replaces the sequential loop in run_tiled."""
    import multiprocessing as mp
    return mp.get_context("spawn").Pool(workers, _pool_init, (path,))


def run_tiled(run, img, dist, unknown, t, m, pool=None):
    """Runs `run(image [1,3,t,t], dist [1,2,t,t]) -> matte [1,4,t,t]` on every band tile (or the tiles in parallel
    on `pool`) and blends the results.
    Returns (matte [4,H,W] float32 with alpha forced outside the band, number of tiles, seconds per tile)."""
    H, W = unknown.shape
    ph, pw = max(H, t), max(W, t)
    img_p, dist_p = pad_to(img, ph, pw), pad_to(dist, ph, pw)
    acc = np.zeros((4, ph, pw), np.float32)
    wsum = np.zeros((ph, pw), np.float32)
    corners = tiles(unknown, t, m)
    crops = [(img_p[None, :, y:y + t, x:x + t].copy(), dist_p[None, :, y:y + t, x:x + t].copy()) for y, x in corners]
    outs = pool.map(_pool_call, crops, chunksize=1) if pool else [timed(run, *c) for c in crops]
    ts = [s for _, s in outs]
    for (y, x), (out, _) in zip(corners, outs):
        wt = np.outer(ramp(t, m, y > 0, y + t < ph), ramp(t, m, x > 0, x + t < pw))
        acc[:, y:y + t, x:x + t] += out[0] * wt
        wsum[y:y + t, x:x + t] += wt
    res = finish(img, dist, acc[:, :H, :W] / np.maximum(wsum[:H, :W], 1e-6))
    return res, len(ts), (float(np.median(ts)) if ts else 0.0)


def finish(img, dist, matte):
    """FBA's demo post-step (also inside the graph): alpha 0 / 1 and F = image on sure pixels. Needed here because
    pixels no tile covered (outside the band) are blank."""
    bg, fg = dist[0] == 0, dist[1] == 0
    matte = matte.copy()
    matte[0][bg], matte[0][fg] = 0, 1
    matte[1:, fg] = img[:, fg]
    return matte


# ---------------------------------------------------------------- models

def original(a):
    """FBA's MattingModule with the pinned weights, in eval mode (fp32, CPU). The repo calls .cuda() at import and
    torch.load without map_location; both are patched for the CPU."""
    import torch
    for p, want in SRC.items():
        assert sha256(os.path.join(a.cache, "fba", p)) == want, f"{p}: sha256 mismatch, run fetch"
    w = os.path.join(a.cache, "fba", "FBA.pth")
    assert sha256(w) == WEIGHTS[1], "FBA.pth: sha256 mismatch, run fetch"
    torch.Tensor.cuda = lambda self, *x, **k: self
    sys.path.insert(0, os.path.join(a.cache, "fba"))
    load = torch.load
    torch.load = lambda f, *x, **k: load(f, map_location="cpu", weights_only=True)
    try:
        from networks.models import build_model
        from networks import transforms
        m = build_model(w)
    finally:
        torch.load = load
    m.eval()  # standardises every WS conv's weights in place (layers_WS.Conv2d.train), as FBA's demo does
    for mod in m.modules():  # freeze that: later .eval() / .train() calls would standardise them again
        if isinstance(mod, torch.nn.Conv2d):
            mod.__class__ = torch.nn.Conv2d
    return m, transforms


def reference_forward(m, transforms, img, dist):
    """The original model on [3,H,W] image + [2,H,W] dist (H, W multiples of 8) -> matte [4,H,W], via FBA's own
    trimap_transform and normalise_image, then the demo's post-step."""
    import torch
    tri = (dist == 0).astype(np.float32)
    tt = transforms.trimap_transform(tri.transpose(1, 2, 0))
    x = torch.from_numpy(img[None])
    with torch.inference_mode():
        y = m(x, torch.from_numpy(tri[None]), transforms.normalise_image(x), torch.from_numpy(tt[None]).float())
    return finish(img, dist, y[0, :4].numpy())


def _lite_class():
    import copy, torch
    import torch.nn as nn
    import torch.nn.functional as F

    def clamp01(x):
        """clamp(x, 0, 1) without RELU_0_TO_1 (what clamp lowers to), which the 2.3.0 GPU delegate rejects."""
        return 1 - F.relu(1 - F.relu(x))

    def adaptive_pool(x, s):
        """adaptive_avg_pool2d(x, s) for any size: PyTorch's bins [floor(i n / s), ceil((i + 1) n / s)) per axis."""
        for dim in (2, 3):
            n = x.shape[dim]
            if n % s == 0:
                x = F.avg_pool2d(x, (n // s, 1) if dim == 2 else (1, n // s))
                continue
            parts = [x.narrow(dim, i * n // s, -(-(i + 1) * n // s) - i * n // s).mean(dim, keepdim=True)
                     for i in range(s)]
            x = torch.cat(parts, dim)
        return x

    class FbaLite(nn.Module):
        def __init__(self, m, fold=True):
            super().__init__()
            m = copy.deepcopy(m)  # the fold below edits weights
            self.enc, self.dec = m.encoder, m.decoder
            self.register_buffer("mean", torch.tensor(MEAN).view(1, 3, 1, 1))
            self.register_buffer("istd", 1 / torch.tensor(STD).view(1, 3, 1, 1))
            k = [1 / (s * math.sqrt(2)) for s in SIGMAS]
            self.register_buffer("gk", torch.tensor(k + k).view(1, 6, 1, 1))
            names = {mod: n for n, mod in m.named_modules()}
            for conv, gn in self.pairs():
                gn.name = names[gn]
                s = 2.0 ** (GN_SHIFT.get(gn.name, 0) if fold else 0)
                with torch.no_grad():
                    conv.weight /= s
                    if conv.bias is not None:
                        conv.bias /= s
                gn.eps_fold = gn.eps / (s * s)

        def pairs(self):
            """Every (conv, GroupNorm) pair; each GroupNorm follows exactly one conv."""
            e, d = self.enc, self.dec
            out = [(e.conv1, e.bn1)]
            for layer in (e.layer1, e.layer2, e.layer3, e.layer4):
                for b in layer:
                    out += [(b.conv1, b.bn1), (b.conv2, b.bn2), (b.conv3, b.bn3)]
                    if b.downsample is not None:
                        out.append((b.downsample[0], b.downsample[1]))
            out += [(p[1], p[2]) for p in d.ppm]
            u = d.conv_up1
            return out + [(u[0], u[1]), (u[3], u[4]), (d.conv_up2[0], d.conv_up2[1]), (d.conv_up3[0], d.conv_up3[1])]

        def cg(self, conv, mod, x):
            """mod(conv(x)) for a GroupNorm mod, with the fold. Works in NHWC (the converter's own layout, so no
            TRANSPOSE) and never reshapes the full tensor: the group statistics are a mean over H, then over (W,
            channels of the group) on the small (1, 1, W, C) result, broadcast back to channels. A mean of means is
            exact here (equal counts). The NPU limits each axis to 65535, which rules out a (1, H*W, 32, C/32) view."""
            x = conv(x)
            B, C, H, W = x.shape
            G = mod.num_groups

            def group_mean(t):  # (B, H, W, C) -> per-group mean, as (B, 1, 1, C)
                m = t.mean(1, keepdim=True).reshape(B, W, G, C // G).mean((1, 3), keepdim=True)
                return torch.cat([m] * (C // G), 3).reshape(B, 1, 1, C)  # not `* ones`: that becomes BROADCAST_TO

            y = x.permute(0, 2, 3, 1)
            d = y - group_mean(y)
            var = group_mean(d * d)
            if PROBE is not None:
                PROBE[mod.name] = max(PROBE.get(mod.name, 0.0), float(d.abs().max()))
            y = (d * torch.rsqrt(var + mod.eps_fold)).permute(0, 3, 1, 2)
            return y * mod.weight.view(1, C, 1, 1) + mod.bias.view(1, C, 1, 1)

        def bottleneck(self, b, x):
            out = F.relu(self.cg(b.conv1, b.bn1, x))
            out = F.relu(self.cg(b.conv2, b.bn2, out))
            out = self.cg(b.conv3, b.bn3, out)
            idt = self.cg(b.downsample[0], b.downsample[1], x) if b.downsample is not None else x
            return F.relu(out + idt)

        def forward(self, image, dist):
            tri = clamp01(1 - dist)  # 1 where dist == 0 (EDT values are 0 or >= 1)
            d = torch.clamp(dist, max=DIST_CLAMP)
            d6 = torch.cat([d[:, :1]] * 3 + [d[:, 1:]] * 3, 1) * self.gk
            tt = torch.exp(-(d6 * d6))  # trimap_transform: exp(-d^2 / (2 sigma^2)), bg then fg
            image_n = (image - self.mean) * self.istd
            e = self.enc
            x = torch.cat((image_n, tt, tri), 1)
            c1 = F.relu(self.cg(e.conv1, e.bn1, x))
            x = F.max_pool2d(c1, 3, 2, 1)
            l1 = x
            for b in e.layer1:
                l1 = self.bottleneck(b, l1)
            x = l1
            for layer in (e.layer2, e.layer3, e.layer4):
                for b in layer:
                    x = self.bottleneck(b, x)
            dec = self.dec
            ppm = [x]
            for p, s in zip(dec.ppm, (1, 2, 3, 6)):
                y = F.leaky_relu(self.cg(p[1], p[2], adaptive_pool(x, s)))
                ppm.append(F.interpolate(y, x.shape[2:], mode="bilinear", align_corners=False))
            x = torch.cat(ppm, 1)
            u = dec.conv_up1
            x = F.leaky_relu(self.cg(u[0], u[1], x))
            x = F.leaky_relu(self.cg(u[3], u[4], x))
            x = F.interpolate(x, scale_factor=2, mode="bilinear", align_corners=False)
            x = torch.cat((x, l1), 1)
            x = F.leaky_relu(self.cg(dec.conv_up2[0], dec.conv_up2[1], x))
            x = F.interpolate(x, scale_factor=2, mode="bilinear", align_corners=False)
            x = torch.cat((x, c1), 1)
            x = F.leaky_relu(self.cg(dec.conv_up3[0], dec.conv_up3[1], x))
            x = F.interpolate(x, scale_factor=2, mode="bilinear", align_corners=False)
            x = dec.conv_up4(torch.cat((x, image_n, image, tri), 1))
            alpha = clamp01(x[:, :1])
            fg, bgc = torch.sigmoid(x[:, 1:4]), torch.sigmoid(x[:, 4:7])
            # fba_fusion (its B update uses the new, unclamped F)
            fg1 = alpha * image + (1 - alpha * alpha) * fg - alpha * (1 - alpha) * bgc
            bg2 = clamp01((1 - alpha) * image + (2 * alpha - alpha * alpha) * bgc - alpha * (1 - alpha) * fg1)
            fg2 = clamp01(fg1)
            fb = fg2 - bg2
            alpha = (alpha * 0.1 + ((image - bg2) * fb).sum(1, keepdim=True)) / ((fb * fb).sum(1, keepdim=True) + 0.1)
            alpha = clamp01(alpha)
            # demo post-step: alpha 0 / 1 and F = image on sure pixels
            t_bg, t_fg = tri[:, :1], tri[:, 1:]
            alpha = alpha * (1 - t_bg - t_fg) + t_fg
            fg2 = fg2 + (image - fg2) * t_fg
            return torch.cat((alpha, fg2), 1)

    return FbaLite


def build_lite(a):
    m, _ = original(a)
    return _lite_class()(m).eval()


# ---------------------------------------------------------------- fetch, masks

def fetch(a):
    d = os.path.join(a.cache, "fba")
    for p, want in SRC.items():
        f = os.path.join(d, p)
        os.makedirs(os.path.dirname(f), exist_ok=True)
        if not os.path.exists(f) or sha256(f) != want:
            get(f"https://raw.githubusercontent.com/MarcoForte/FBA_Matting/{REV}/{p}", f)
        assert sha256(f) == want, f"{p}: sha256 mismatch"
    w = os.path.join(d, "FBA.pth")
    if not os.path.exists(w) or sha256(w) != WEIGHTS[1]:
        import subprocess  # Google Drive; gdown handles its confirm page
        subprocess.run(["uvx", "gdown", WEIGHTS[0], "-O", w], check=True)
    assert sha256(w) == WEIGHTS[1], "FBA.pth: sha256 mismatch"
    from PIL import Image
    os.makedirs(os.path.join(a.cache, "photos", "orig"), exist_ok=True)
    for name, (path, want) in HARD.items():
        src = os.path.join(a.cache, "photos", "orig", name + ".jpg")
        if not os.path.exists(src) or sha256(src) != want:
            print("downloading", name, flush=True)
            get("https://upload.wikimedia.org/wikipedia/commons/" + path, src)
            time.sleep(5)
        assert sha256(src) == want, f"{name}: sha256 mismatch"
        dst = os.path.join(a.cache, "photos", name + ".png")
        if not os.path.exists(dst):
            from PIL import ImageOps
            im = ImageOps.exif_transpose(Image.open(src)).convert("RGB")
            s = HARD_EDGE / max(im.size)
            im.resize((round(im.width * s), round(im.height * s)), Image.LANCZOS).save(dst)
        print(name, Image.open(dst).size, flush=True)
    o = os.path.join(a.cache, ISNET[0])
    if not os.path.exists(o) or sha256(o) != ISNET[1]:
        get("https://github.com/danielgatis/rembg/releases/download/v0.0.0/" + ISNET[0], o)
    assert sha256(o) == ISNET[1], f"{ISNET[0]}: sha256 mismatch"
    il.fetch(argparse.Namespace(photo_dir=COCO))


def masks(a):
    """Coarse masks: IS-Net (isnet-general-use.onnx, ONNX Runtime) as isnet_litert.py runs it (1024 bilinear squash,
    min-max normalised), then bilinear to the photo size."""
    import onnxruntime as ort, cv2
    so = ort.SessionOptions()
    so.intra_op_num_threads = a.threads
    sess = ort.InferenceSession(os.path.join(a.cache, ISNET[0]), so, providers=["CPUExecutionProvider"])
    os.makedirs(os.path.join(a.cache, "masks"), exist_ok=True)
    for name, path in photos(a) + calib_photos(a.calib):
        out = os.path.join(a.cache, "masks", name + ".npy")
        if os.path.exists(out):
            continue
        y = sess.run(["output_image"], {"input_image": il.load_photo(path)})[0].reshape(il.SIZE, il.SIZE)
        y = (y - y.min()) / max(float(y.max() - y.min()), 1e-9)
        h, w = load_rgb(path).shape[:2]
        np.save(out, cv2.resize(y, (w, h), interpolation=cv2.INTER_LINEAR).astype(np.float16))
        print(name, flush=True)


# ---------------------------------------------------------------- check, ranges

def check(a):
    """Original vs rewrite on whole photos padded to multiples of 8 (fp32), and with --half the rewrite in fp16."""
    import copy, torch
    torch.set_num_threads(a.threads)
    m, tr = original(a)
    lite = _lite_class()(m)
    half = copy.deepcopy(lite).half() if a.half else None
    worst = 0.0
    for name, path in photos(a, "coco")[:a.n or 6]:
        img, dist, unk = inputs(a, name, path)
        H, W = unk.shape
        h8, w8 = -(-H // 8) * 8, -(-W // 8) * 8
        img_p = pad_to(img, h8, w8)
        tri = pad_to(dist, h8, w8) == 0  # distances of the padded trimap, so both models get the same input
        dist_p = distances(tri[1], tri[0])
        ref = reference_forward(m, tr, img_p, dist_p)
        with torch.inference_mode():
            y = lite(torch.from_numpy(img_p[None]), torch.from_numpy(dist_p[None]))[0].numpy()
            yh = half(torch.from_numpy(img_p[None]).half(), torch.from_numpy(dist_p[None]).half())[0].float().numpy() \
                if half else None
        d = np.abs(ref - y)[:, :H, :W]
        worst = max(worst, float(d.max()))
        msg = f"{name}: max |orig - rewrite| alpha {d[0].max():.2e}, F {d[1:].max():.2e}"
        if half:
            dh = np.abs(ref[0] - yh[0])[:H, :W][unk]
            msg += f"; fp16 alpha MAD in band {dh.mean():.4f}, max {dh.max():.3f}, non-finite {int((~np.isfinite(yh)).sum())}"
        print(msg, flush=True)
    print(f"worst max abs difference: {worst:.2e}")


def ranges(a):
    """The fp16 risk in GroupNorm: the largest |x - mean| at each norm without the fold (fp16's max is 65504, so the
    squared deviation overflows above 255), over the first band tile of each photo at each tile size. Prints GN_SHIFT."""
    import torch
    torch.set_num_threads(a.threads)
    global PROBE
    m, _ = original(a)
    lite = _lite_class()(m, fold=False)
    PROBE = {}
    for t in a.tiles:
        for name, path in photos(a, "hard" if t > 512 else "all"):
            img, dist, unk = inputs(a, name, path)
            ph, pw = max(unk.shape[0], t), max(unk.shape[1], t)
            img, dist = pad_to(img, ph, pw), pad_to(dist, ph, pw)
            y, x = tiles(unk, t, MARGIN[t])[0]
            with torch.inference_mode():
                lite(torch.from_numpy(img[None, :, y:y + t, x:x + t].copy()),
                     torch.from_numpy(dist[None, :, y:y + t, x:x + t].copy()))
    dev, PROBE = PROBE, None
    for n, v in sorted(dev.items(), key=lambda kv: -kv[1])[:16]:
        print(f"{n:28} max |x - mean| {v:10.1f}" + ("  overflows fp16 when squared" if v * v > 65504 else ""))
    shift = {n: math.ceil(math.log2(v / 64)) for n, v in dev.items() if v > 64}
    print("GN_SHIFT =", json.dumps(dict(sorted(shift.items()))))


# ---------------------------------------------------------------- references: whole photo and tiled (PyTorch)

def ref_path(a, name, kind):
    return os.path.join(a.cache, "refs", f"{name}-{kind}.npz")


def save_matte(path, matte):
    """alpha in float32 (fp32 comparisons need it), F in float16."""
    os.makedirs(os.path.dirname(path), exist_ok=True)
    np.savez(path, alpha=matte[0].astype(np.float32), fg=matte[1:].astype(np.float16))


def load_alpha(path):
    return np.load(path)["alpha"]


def band_error(alpha, ref, unk):
    """(MAD, SAD in thousands) of alpha against ref over the unknown band (sure pixels agree by construction)."""
    d = np.abs(alpha - ref)[unk]
    return float(d.mean()) if d.size else 0.0, float(d.sum()) / 1000


def refs(a):
    """PyTorch references. `whole`: the original model on the whole photo (edge-padded to a multiple of 8).
    `T-m`: the rewrite (fp32) on T x T band tiles with margin m, blended as the app would. Prints the tiling error
    (tiled vs whole) per tile size and margin: this is what picks MARGIN."""
    import torch
    torch.set_num_threads(a.threads)
    m, tr = original(a)
    lite = _lite_class()(m)

    def run(img, dist):
        with torch.inference_mode():
            return lite(torch.from_numpy(img), torch.from_numpy(dist)).numpy()

    rows = {}
    for name, path in photos(a, a.set):
        img, dist, unk = inputs(a, name, path)
        H, W = unk.shape
        wp = ref_path(a, name, "whole")
        if not os.path.exists(wp):
            h8, w8 = -(-H // 8) * 8, -(-W // 8) * 8
            t = time.perf_counter()
            matte = reference_forward(m, tr, pad_to(img, h8, w8), pad_to(dist, h8, w8))[:, :H, :W]
            print(f"{name}: whole photo {W}x{H}, {time.perf_counter() - t:.1f} s", flush=True)
            save_matte(wp, matte)
        whole = load_alpha(wp)
        for t in a.tiles:
            for mg in a.margins or [MARGIN[t]]:
                tp = ref_path(a, name, f"{t}-{mg}")
                if not os.path.exists(tp):
                    matte, n, s = run_tiled(run, img, dist, unk, t, mg)
                    save_matte(tp, matte)
                    print(f"{name}: {n} tiles of {t} (margin {mg}), {s:.2f} s per tile", flush=True)
                mad, sad = band_error(load_alpha(tp), whole, unk)
                rows.setdefault((t, mg), []).append((name, mad, sad, int(unk.sum()), len(tiles(unk, t, mg))))
    print("| tile | margin | photos | band px (mean) | tiles (mean) | mean MAD | worst MAD (photo) | mean SAD | worst SAD |")
    print("|---|---|---|---|---|---|---|---|---|")
    for (t, mg), r in sorted(rows.items()):
        w = max(r, key=lambda x: x[1])
        print(f"| {t} | {mg} | {len(r)} | {np.mean([x[3] for x in r]):.0f} | {np.mean([x[4] for x in r]):.1f} | "
              f"{np.mean([x[1] for x in r]):.4f} | {w[1]:.4f} ({w[0]}) | {np.mean([x[2] for x in r]):.2f} | "
              f"{max(x[2] for x in r):.2f} |")


# ---------------------------------------------------------------- convert

def convert(a):
    os.makedirs(a.out, exist_ok=True)
    work = os.path.join(a.out, ".work")
    os.makedirs(work, exist_ok=True)
    for t in a.tiles:
        fp32 = os.path.join(a.out, f"fba-{t}-fp32.tflite")
        if "fp32" in a.files or not os.path.exists(fp32):
            import torch, litert_torch
            lite = build_lite(a)
            img, dist = torch.rand(1, 3, t, t), torch.rand(1, 2, t, t) * 100
            edge = litert_torch.convert(lite, (img, dist))
            tmp = os.path.join(work, f"fba-{t}-raw.tflite")
            edge.export(tmp)
            rename_io(tmp, fp32)
            print("wrote", fp32, os.path.getsize(fp32), flush=True)
        from ai_edge_quantizer import calibrator, quantizer, recipe_manager, qtyping
        if "fp16" in a.files:
            rm = recipe_manager.RecipeManager()
            rm.add_weight_only_config(regex=".*", operation_name=qtyping.TFLOperationName.ALL_SUPPORTED,
                                      num_bits=16, algorithm_key="float_casting")
            write_quantized(quantizer.Quantizer(fp32, rm.get_quantization_recipe()), None, a, f"fba-{t}-fp16.tflite")
        if "a16w8" in a.files:
            import ben2_litert as bl, pickle
            # SUB stays float too: an int16 SUB in the fusion fails to prepare (sub.cc: input1_shift <= 0)
            recipe = bl.a16w8_recipe() + [{"regex": ".*", "operation": "SUB", "algorithm_key": "no_quantize"}]
            q = quantizer.Quantizer(fp32, recipe)
            cache = os.path.join(work, f"fba-{t}-calib-{a.calib}.pkl")
            if os.path.exists(cache) and os.path.getmtime(cache) > os.path.getmtime(fp32):
                cal = pickle.load(open(cache, "rb"))
            else:  # profiler-based: min/max tracked while the graph runs (ben2_litert.py)
                cal = q.calibrate({SIGNATURE: CalibTiles(a, t)}, num_threads=a.threads,
                                  mode=calibrator.CalibrationMode.CALIBRATION_PROFILER_BASED)
                pickle.dump(cal, open(cache, "wb"))
            write_quantized(q, cal, a, f"fba-{t}-a16w8.tflite")


class CalibTiles:
    """Calibration inputs: the first band tile of each COCO calibration photo, loaded one at a time."""
    def __init__(self, a, t): self.a, self.t, self.items = a, t, calib_photos(a.calib)
    def __len__(self): return len(self.items)

    def __iter__(self):
        for name, path in self.items:
            img, dist, unk = inputs(self.a, name, path)
            ph, pw = max(unk.shape[0], self.t), max(unk.shape[1], self.t)
            img, dist = pad_to(img, ph, pw), pad_to(dist, ph, pw)
            y, x = (tiles(unk, self.t, MARGIN[self.t]) or [(0, 0)])[0]
            yield {"image": img[None, :, y:y + self.t, x:x + self.t].copy(),
                   "dist": dist[None, :, y:y + self.t, x:x + self.t].copy()}


def write_quantized(q, cal, a, name):
    tmp = os.path.join(a.out, ".work", name)
    q.quantize(cal, enable_progress_bar=False, enable_progress_report=False).export_model(tmp, overwrite=True)
    rename_io(tmp, os.path.join(a.out, name))
    print("wrote", name, os.path.getsize(os.path.join(a.out, name)), "bytes", flush=True)


def rename_io(src, dst):
    """Names the inputs `image` (3 channels) and `dist` (2), the output `matte` (tensor and signature), and inlines
    the quantizer's external buffers so the file is self-contained."""
    import flatbuffers
    from ai_edge_litert import schema_py_generated as S
    buf = bytearray(open(src, "rb").read())
    m = S.ModelT.InitFromObj(S.Model.GetRootAsModel(buf, 0))
    for b in m.buffers:
        if b.size:
            b.data = np.frombuffer(buf, np.uint8, int(b.size), int(b.offset))
            b.offset = b.size = 0
    g = m.subgraphs[0]
    assert len(g.inputs) == 2 and len(g.outputs) == 1
    names = {}
    for i in g.inputs:
        names[i] = {3: b"image", 2: b"dist"}[int(g.tensors[i].shape[1])]
    names[g.outputs[0]] = b"matte"
    for i, n in names.items():
        g.tensors[i].name = n
    for sig in m.signatureDefs or []:
        sig.signatureKey = SIGNATURE.encode()
        for t in list(sig.inputs) + list(sig.outputs):
            t.name = names[t.tensorIndex]
    b = flatbuffers.Builder(1 << 20)
    b.Finish(m.Pack(b), b"TFL3")
    open(dst, "wb").write(b.Output())


# ---------------------------------------------------------------- eval

def cpu_runner(path, threads):
    from ai_edge_litert.interpreter import Interpreter
    it = Interpreter(model_path=path, num_threads=threads)
    r = it.get_signature_runner(SIGNATURE)
    return lambda img, dist: r(image=img, dist=dist)["matte"]


def gpu_runner(path, threads):
    """LiteRT's CompiledModel, GPU only (no CPU fallback). The desktop wheel's GPU accelerator is WebGPU, not the
    phone's OpenCL delegate: this checks op coverage and fp16-ish arithmetic, not phone speed."""
    from ai_edge_litert.compiled_model import CompiledModel
    from ai_edge_litert.hardware_accelerator import HardwareAccelerator
    m = CompiledModel.from_file(path, hardware_accel=HardwareAccelerator.GPU)
    print(f"{os.path.basename(path)}: fully accelerated on the GPU: {m.is_fully_accelerated()}", flush=True)
    order = m.get_signature_list()[SIGNATURE]["inputs"]
    ins, outs = m.create_input_buffers(0), m.create_output_buffers(0)

    def run(img, dist):
        x = {"image": img, "dist": dist}
        for buf, n in zip(ins, order):
            buf.write(x[n])
        m.run_by_index(0, ins, outs)
        return outs[0].read(img.size // 3 * 4, np.float32).reshape(1, 4, *img.shape[2:])
    return run


def evaluate(a):
    """Each file, tiled as the app would, against PyTorch in the unknown band: `tiled` (the rewrite on the same
    tiles, fp32: the conversion error) and `whole` (the original on the whole photo: conversion + tiling).
    Prints one table per photo set (hard, coco); per-photo rows go to fba-eval-SET[-gpu][-FILE].json in --out."""
    paths = a.models or sorted(p for p in glob.glob(os.path.join(a.out, "fba-*.tflite")) if "mt6991" not in p)
    rows = []
    for p in paths:
        t = int(os.path.basename(p).split("-")[1])
        slow = "a16w8" in p and not a.gpu
        pool = pool_runner(p, a.workers) if slow else None
        run = None if pool else (gpu_runner if a.gpu else cpu_runner)(p, a.threads)
        for name, path in photos(a, a.set)[:a.n_slow if slow else None]:
            img, dist, unk = inputs(a, name, path)
            matte, n, s = run_tiled(run, img, dist, unk, t, MARGIN[t], pool)
            if name in HARD:
                save_matte(os.path.join(a.cache, "out", f"{name}-{os.path.basename(p)[:-7]}{'-gpu' if a.gpu else ''}.npz"), matte)
            r = dict(file=os.path.basename(p), photo=name, set="hard" if name in HARD else "coco", tiles=n, s_per_tile=s)
            for k in ("tiled", "whole"):
                r[k] = band_error(matte[0], load_alpha(ref_path(a, name, "whole" if k == "whole" else f"{t}-{MARGIN[t]}")), unk)
            rows.append(r)
            print(json.dumps(r), flush=True)
        if pool:
            pool.close()
    dev = "GPU (WebGPU)" if a.gpu else f"CPU, {a.threads} threads"
    for st in ("hard", "coco"):
        print(f"\n{st} photos, {dev}\n| file | photos | MAD vs tiled | worst | SAD vs tiled | worst | MAD vs whole | worst "
              "(photo) | SAD vs whole | worst | s/tile |\n|---|---|---|---|---|---|---|---|---|---|---|")
        for p in paths:
            v = [r for r in rows if r["file"] == os.path.basename(p) and r["set"] == st]
            if not v:
                continue
            col = lambda k, i: [r[k][i] for r in v]
            w = max(v, key=lambda r: r["whole"][0])
            ts = [r["s_per_tile"] for r in v]
            print(f"| {v[0]['file']} | {len(v)} | {np.mean(col('tiled', 0)):.5f} | {max(col('tiled', 0)):.5f} | "
                  f"{np.mean(col('tiled', 1)):.3f} | {max(col('tiled', 1)):.3f} | {np.mean(col('whole', 0)):.4f} | "
                  f"{w['whole'][0]:.4f} ({w['photo']}) | {np.mean(col('whole', 1)):.2f} | {max(col('whole', 1)):.2f} | "
                  f"{np.median(ts[1:] if len(ts) > 1 else ts):.2f} |")
    out = os.path.join(a.out, f"fba-eval-{a.set}{'-gpu' if a.gpu else ''}{'-' + os.path.basename(a.models[0])[:-7] if a.models and len(a.models) == 1 else ''}.json")
    json.dump(rows, open(out, "w"), indent=1)


# ---------------------------------------------------------------- show

def show(a):
    """coarse mask | FBA alpha | cut-out on a checkerboard, for the hard photos, from `eval`'s saved mattes."""
    from PIL import Image
    src = a.matte or "fba-1024-fp16-gpu"
    os.makedirs(os.path.join(a.cache, "out"), exist_ok=True)
    for name, path in photos(a, "hard"):
        f = os.path.join(a.cache, "out", f"{name}-{src}.npz")
        d = np.load(f if os.path.exists(f) else ref_path(a, name, "whole"))
        alpha, fg = d["alpha"], d["fg"].astype(np.float32).transpose(1, 2, 0)
        h, w = alpha.shape
        yy, xx = np.mgrid[:h, :w]
        board = np.where(((yy // 24) + (xx // 24)) % 2 == 0, 0.85, 0.6)[..., None]
        cut = fg * alpha[..., None] + board * (1 - alpha[..., None])
        gray = lambda m: np.repeat(m[..., None], 3, 2)
        row = np.concatenate([gray(coarse(a, name)), gray(alpha), cut], 1)
        out = os.path.join(a.cache, "out", f"{name}-side-by-side.png")
        Image.fromarray((np.clip(row, 0, 1) * 255 + 0.5).astype(np.uint8)).save(out)
        print(out, "from", os.path.basename(f) if os.path.exists(f) else "PyTorch whole photo")


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(required=True)
    cmds = {k: v for k, v in globals().items() if k in ("fetch", "masks", "check", "ranges", "refs", "convert", "show")}
    cmds["eval"] = globals().get("evaluate")
    for name, fn in cmds.items():
        if fn is None:
            continue
        p = sub.add_parser(name)
        p.add_argument("cache", help="work folder: FBA source + weights, photos, masks, references (~/.cache/prism-fba)")
        p.add_argument("--out", default="target/models")
        p.add_argument("--threads", type=int, default=8)
        p.add_argument("-n", type=int, default=None, help="use the first n photos")
        p.add_argument("--calib", type=int, default=16, help="calibration photos (COCO calib set) for a16w8")
        p.set_defaults(fn=fn)
        if name == "check":
            p.add_argument("--half", action="store_true", help="also run the rewrite in fp16")
        if name in ("refs", "convert", "ranges"):
            p.add_argument("--tiles", type=int, nargs="+", default=list(TILES))
        if name in ("refs", "eval"):
            p.add_argument("--set", default="all", choices=("all", "hard", "coco"))
        if name == "refs":
            p.add_argument("--margins", type=int, nargs="*", help="margins to try (default: MARGIN per tile size)")
        if name == "convert":
            p.add_argument("--files", nargs="+", default=["fp32", "fp16"], help="fp32 fp16 a16w8")
        if name == "eval":
            p.add_argument("--models", nargs="*", help="files to evaluate (default: every fba-*.tflite in --out)")
            p.add_argument("--gpu", action="store_true", help="run the files on this machine's GPU (WebGPU)")
            p.add_argument("--n-slow", type=int, default=5, help="photos for a16w8 on the CPU (int16 is slow)")
            p.add_argument("--workers", type=int, default=15, help="processes for a16w8 on the CPU (1 thread each)")
        if name == "show":
            p.add_argument("--matte", help="saved matte suffix in out/ (default fba-1024-fp16-gpu)")
    a = ap.parse_args()
    a.cache = os.path.expanduser(a.cache)
    a.fn(a)
