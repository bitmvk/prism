"""Converts BiRefNet_lite (Swin-T, general use) to LiteRT (.tflite) files and measures what each loses; also writes
the desktop ONNX with native DeformConv.

The graph is rewritten so every op is one LiteRT's GPU delegate takes (check with `litert_gpu_ops.py`):
- LiteRT has no deformable conv, so the decoder's `torchvision.ops.deform_conv2d` becomes bilinear sampling by row
  lookup in an [H*W+1, C] pixel table (the extra row, made with a PAD, is the zero padding), then FULLY_CONNECTED.
  The lookup is `F.embedding`, which converts to EMBEDDING_LOOKUP; `embedding_to_gather` rewrites that to GATHER.
- Swin's window partition and attention use 4-D tensors only (the delegate takes at most 4 dimensions).
- The head's 1x1 conv runs before the last upsample instead of after (exact, both are linear).

Files written to --out (default target/models), all with float32 input `input_image` [1,3,1024,1024]
(NCHW, RGB, ImageNet mean/std on 0..1) and float32 output `output_image` [1,1,1024,1024] (logits, apply a sigmoid),
same as the ONNX model:
  birefnet-fp32.tflite            reference
  birefnet-fp16.tflite            fp16 weights, float32 compute and I/O (GPU)
  birefnet-int8-weights.tflite    int8 weights, float32 compute (dequantized at load)
  birefnet-int8.tflite            static int8 where the quantizer can (see `static_recipe`), float elsewhere
  birefnet-int8-mixed.tflite      as int8, plus the decoder's last stage and the output head in float
  birefnet-int8-decoder.tflite    as int8, plus the Swin backbone in float
  birefnet-int8-backbone.tflite   as int8, but only the backbone int8
The static int8 files fail the accuracy bar (int8 activations in the backbone break it); they are kept as attempts.

Setup (Python 3.12, CPU torch):
  uv venv --python 3.12 .venv-birefnet && . .venv-birefnet/bin/activate
  uv pip install --index-url https://download.pytorch.org/whl/cpu torch==2.9.1+cpu torchvision==0.24.1+cpu
  uv pip install litert-torch==0.10.0 torchao==0.17.0 jax==0.11.2 jaxlib==0.11.2 timm==1.0.31 einops kornia \
      opencv-python-headless huggingface_hub onnx==1.23.2 onnxruntime==1.32.0
  # resolves to: ai-edge-litert==2.3.0 ai-edge-quantizer==0.10.1 litert-converter==0.5.0 numpy==2.5.5
  # torchao 0.17 and jax 0.11.2 are pins: newer torchao fails to import with this torch, and jax 0.12's GELU
  # lowering (vhlo.fma_v1) fails litert-torch's StableHLO serialisation.
  git clone https://github.com/ZhengPeng7/BiRefNet && git -C BiRefNet checkout 7982911c8eaf343995f73bf7d73f48a9a0e4fef6
  curl -LO https://github.com/ZhengPeng7/BiRefNet/releases/download/v1/BiRefNet-general-bb_swin_v1_tiny-epoch_232.pth
  # sha256 6a1e050c6ec2697e5ed268455df544782b023acf8643ab771250979094875ab1

Run (photos from `isnet_litert.py fetch`, the same 30 eval and 128 calibration COCO photos):
  python models/export/birefnet_litert.py convert BiRefNet/ BiRefNet-...-epoch_232.pth photos/
  python models/export/birefnet_litert.py onnx    BiRefNet/ BiRefNet-...-epoch_232.pth target/models/birefnet-lite.onnx
  python models/export/birefnet_litert.py eval    BiRefNet/ BiRefNet-...-epoch_232.pth photos/
  python models/export/birefnet_litert.py reference BiRefNet/ BiRefNet-...-epoch_232.pth photo.jpg mask.f32
The reference is the PyTorch model with torchvision's deform_conv2d. Study: docs/research/ai-mask-models.md, section 10.
"""
import argparse, glob, json, os, re, sys, time, types
import numpy as np
from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
PHOTOS = json.load(open(os.path.join(HERE, "isnet_litert_photos.json")))
SIZE = 1024
MEAN = np.array([0.485, 0.456, 0.406], np.float32)
STD = np.array([0.229, 0.224, 0.225], np.float32)
SIGNATURE = "serving_default"
# Largest gathered block, in elements: a deform conv samples this many [4*H*W, C] rows per GATHER.
GATHER_BUDGET = 1 << 24


def load_photo(path):
    """Photo -> model input [1,3,1024,1024]: RGB, bilinear squash to 1024x1024, /255, ImageNet mean/std."""
    im = Image.open(path).convert("RGB").resize((SIZE, SIZE), Image.BILINEAR)
    return ((np.asarray(im, np.float32) / 255.0 - MEAN) / STD).transpose(2, 0, 1)[None].copy()


def photo_files(photo_dir, ids):
    return [os.path.join(photo_dir, f"{i:012d}.jpg") for i in ids]


def sigmoid(x):
    return 1.0 / (1.0 + np.exp(-x))


# ---------------------------------------------------------------- model

def load_net(repo):
    """BiRefNet from its repo checkout, configured as the lite general model (Swin-T backbone), eval mode, no
    weights. The repo's config.py picks its backbone by list index, so the module is loaded with that pick
    replaced by 'swin_v1_t'; plain attention instead of SDPA (same maths, fewer ops for the converter)."""
    sys.path.insert(0, os.path.abspath(repo))
    src = open(os.path.join(repo, "config.py")).read()
    src, n = re.subn(r"self\.bb = \[[^\]]*\]\[\d+\]", "self.bb = 'swin_v1_t'", src)
    assert n == 1, "config.py changed: cannot set the backbone"
    src = src.replace("self.SDPA_enabled = True", "self.SDPA_enabled = False")
    cfg = types.ModuleType("config")
    cfg.__file__ = os.path.join(repo, "config.py")
    exec(compile(src, cfg.__file__, "exec"), cfg.__dict__)
    sys.modules["config"] = cfg
    cwd = os.getcwd()
    os.chdir(repo)  # BiRefNet's modules read files relative to the repo at import
    try:
        from models.birefnet import BiRefNet
    finally:
        os.chdir(cwd)
    return BiRefNet(bb_pretrained=False)


def load_weights(net, weights):
    import torch
    from utils import check_state_dict
    net.load_state_dict(check_state_dict(torch.load(weights, map_location="cpu", weights_only=True)))
    return net.eval()


def sample_grid(offset, mask, kh, kw, pad):
    """Where torchvision's `deform_conv2d` (stride 1, dilation 1, one offset group, batch 1) samples, as rows of an
    [H*W+1, C] pixel table: for each kernel point and output pixel, the 4 bilinear corners' row indices
    (int32 [K, 4*H*W]; row H*W is the zero row for corners outside the image) and weights times the modulation mask
    (float [K, 4, H*W, 1])."""
    import torch
    _, _, H, W = offset.shape
    K = kh * kw
    ky = torch.tensor([float(i // kw) for i in range(K)])  # literals: torch.repeat would leave BROADCAST_TO ops
    kx = torch.tensor([float(i % kw) for i in range(K)])
    gy = torch.arange(H, dtype=torch.float32)
    gx = torch.arange(W, dtype=torch.float32)
    off = offset.reshape(K, 2, H, W)
    py = (gy.view(1, H, 1) - pad + ky.view(K, 1, 1)) + off[:, 0]  # [K,H,W] sample rows
    px = (gx.view(1, 1, W) - pad + kx.view(K, 1, 1)) + off[:, 1]
    y0, x0 = torch.floor(py), torch.floor(px)
    ly, lx = py - y0, px - x0
    m = mask.reshape(K, H, W)
    idx, wts = [], []
    for dy, dx, w in ((0, 0, (1 - ly) * (1 - lx)), (0, 1, (1 - ly) * lx), (1, 0, ly * (1 - lx)), (1, 1, ly * lx)):
        yc, xc = y0 + dy, x0 + dx
        inside = ((yc >= 0) & (yc <= H - 1) & (xc >= 0) & (xc <= W - 1)).float()
        idx.append(inside * (yc * W + xc - H * W) + H * W)  # the zero row when outside
        wts.append(w * m)
    idx = torch.stack(idx, 1).to(torch.int32).reshape(K, 4 * H * W)
    wts = torch.stack(wts, 1).reshape(K, 4, H * W, 1)
    return idx, wts


def deform_conv_gather(x, idx, wts, weight, bias):
    """The deformable conv itself, from `sample_grid`'s rows and weights: bilinear sampling by row lookup
    (`F.embedding`, which becomes EMBEDDING_LOOKUP and then GATHER, see `embedding_to_gather`) in the [H*W+1, C]
    pixel table, then a FULLY_CONNECTED with the conv weights. Kernel points are done
    in chunks so no gathered block exceeds GATHER_BUDGET elements."""
    import torch
    import torch.nn.functional as F
    _, C, H, W = x.shape
    O, _, kh, kw = weight.shape
    K = kh * kw
    # [HW+1, C], the last row zero: a 3-D PAD (GPU-friendly; a concatenated constant row trips the int8 quantizer)
    table = F.pad(x.reshape(1, C, H * W), (0, 1)).reshape(C, H * W + 1).transpose(0, 1)
    wk = weight.permute(2, 3, 1, 0).reshape(K, C, O)  # kernel point, in channel, out channel
    chunk = max(1, GATHER_BUDGET // (4 * H * W * C))
    out = None
    for k in range(0, K, chunk):
        n = min(chunk, K - k)
        g = F.embedding(idx[k:k + n].reshape(-1), table).reshape(n, 4, H * W, C)
        s = (g * wts[k:k + n]).sum(1)  # [n, HW, C]
        s = s.permute(1, 0, 2).reshape(H * W, n * C)
        y = F.linear(s, wk[k:k + n].reshape(n * C, O).transpose(0, 1))
        out = y if out is None else out + y
    out = out.transpose(0, 1).reshape(1, O, H, W)
    return out if bias is None else out + bias.view(1, O, 1, 1)


class SampleGrid(__import__("torch").nn.Module):
    """`sample_grid` as a module, so its ops carry `SampleGrid` in their tensor names (int8 recipes keep them float:
    pixel coordinates do not survive 8 bits)."""
    def __init__(self, kh, kw, pad):
        super().__init__()
        self.kh, self.kw, self.pad = kh, kw, pad

    def forward(self, offset, mask):
        return sample_grid(offset, mask, self.kh, self.kw, self.pad)


def prepare_for_litert(net):
    """Points `net`'s DeformableConv2d layers at `sample_grid` + `deform_conv_gather`, and makes the Swin window
    shuffles and attention 4-D (batch 1): LiteRT's GPU delegate takes tensors of up to 4 dimensions."""
    import torch
    from models.modules.deform_conv import DeformableConv2d
    from models.backbones import swin_v1

    for m in net.modules():
        if isinstance(m, DeformableConv2d):
            kh, kw = m.regular_conv.kernel_size
            m.grid = SampleGrid(kh, kw, m.padding)

    def forward(self, x):
        idx, wts = self.grid(self.offset_conv(x), 2.0 * torch.sigmoid(self.modulator_conv(x)))
        return deform_conv_gather(x, idx, wts, self.regular_conv.weight, self.regular_conv.bias)
    DeformableConv2d.forward = forward

    def attention(self, x, mask=None):
        # WindowAttention.forward without SDPA, with 4-D tensors only (batch 1, so one mask per window)
        B_, N, C = x.shape
        h = self.num_heads
        qkv = self.qkv(x).reshape(B_, N, 3 * h, C // h).permute(0, 2, 1, 3)  # [B_, 3h, N, d]
        q, k, v = qkv[:, :h] * self.scale, qkv[:, h:2 * h], qkv[:, 2 * h:]
        bias = self.relative_position_bias_table[self.relative_position_index.view(-1)].view(N, N, -1)
        attn = q @ k.transpose(-2, -1) + bias.permute(2, 0, 1).unsqueeze(0)
        if mask is not None:
            attn = attn + mask.unsqueeze(1)
        x = (self.softmax(attn) @ v).transpose(1, 2).reshape(B_, N, C)
        return self.proj(x)
    swin_v1.WindowAttention.forward = attention

    def window_partition(x, ws):
        _, H, W, C = x.shape
        return x.reshape(H // ws, ws, W // ws, ws * C).permute(0, 2, 1, 3).reshape(-1, ws, ws, C)

    def window_reverse(windows, ws, H, W):
        C = windows.shape[-1]
        return windows.reshape(H // ws, W // ws, ws, ws * C).permute(0, 2, 1, 3).reshape(1, H, W, C)
    swin_v1.window_partition, swin_v1.window_reverse = window_partition, window_reverse


def patches(x, ref):
    """BiRefNet's `image2patches(x, patch_ref=ref, 'b c (hg h) (wg w) -> b (c hg wg) h w')` for batch 1, with 4-D
    tensors only (einops' version is 6-D, which LiteRT's GPU delegate does not take)."""
    _, c, H, W = x.shape
    h, w = ref.shape[-2:]
    hg, wg = H // h, W // w
    return x.reshape(c * hg, h, wg, w).permute(0, 2, 1, 3).reshape(1, c * hg * wg, h, w)


class Final(__import__("torch").nn.Module):
    """BiRefNet's inference forward (eval, the config of the lite general model), returning only the final logit
    map. Same maths as `BiRefNet.forward(x)[-1]`, rearranged for a phone: the output head's 1x1 conv runs before the
    last bilinear upsample instead of after it (both are linear, so they commute), which keeps a 96-channel
    1024x1024 tensor out of the graph."""
    def __init__(self, net):
        super().__init__()
        self.net = net

    def forward(self, input_image):
        import torch
        import torch.nn.functional as F
        x = input_image
        up = lambda t, ref: F.interpolate(t, size=ref.shape[2:], mode="bilinear", align_corners=True)
        net, d = self.net, self.net.decoder
        (x1, x2, x3, x4), _ = net.forward_enc(x)
        x4 = net.squeeze_module(x4)
        x4 = torch.cat((x4, d.ipt_blk5(up(patches(x, x4), x4))), 1)
        p4 = d.decoder_block4(x4)
        p4 = p4 * d.gdt_convs_attn_4(d.gdt_convs_4(p4)).sigmoid()
        _p3 = up(p4, x3) + d.lateral_block4(x3)
        _p3 = torch.cat((_p3, d.ipt_blk4(up(patches(x, _p3), x3))), 1)
        p3 = d.decoder_block3(_p3)
        p3 = p3 * d.gdt_convs_attn_3(d.gdt_convs_3(p3)).sigmoid()
        _p2 = up(p3, x2) + d.lateral_block3(x2)
        _p2 = torch.cat((_p2, d.ipt_blk3(up(patches(x, _p2), x2))), 1)
        p2 = d.decoder_block2(_p2)
        p2 = p2 * d.gdt_convs_attn_2(d.gdt_convs_2(p2)).sigmoid()
        _p1 = up(p2, x1) + d.lateral_block2(x1)
        _p1 = torch.cat((_p1, d.ipt_blk2(up(patches(x, _p1), x1))), 1)
        _p1 = d.decoder_block1(_p1)
        # conv_out1(cat(up(_p1), ipt_blk1(x))) with the conv split by input channel and the upsample moved last
        head = d.conv_out1[0]
        n = _p1.shape[1]
        out = up(F.conv2d(_p1, head.weight[:, :n]), x) + F.conv2d(d.ipt_blk1(x), head.weight[:, n:], head.bias)
        return {"output_image": out}


class Original(__import__("torch").nn.Module):
    """The unmodified model, final map only: the reference."""
    def __init__(self, net):
        super().__init__()
        self.net = net

    def forward(self, x):
        return self.net(x)[-1]


def net_from(args):
    return load_weights(load_net(args.repo), args.weights)


# ---------------------------------------------------------------- convert

# Tensors int8 recipes keep float, as regexes on litert-torch's names (module paths). The sampling grid holds pixel
# coordinates; the attention logits get Swin's -inf mask added (made in BasicLayer), which has no int8 range. The
# attention's qkv and proj layers are Linear submodules, so they still quantise.
KEEP_FLOAT = [".*SampleGrid.*", ".*WindowAttention_attn(;|/torch.nn.modules.activation.Softmax).*",
              r".*BasicLayer_\d+;.*"]
# The int8-mixed file also keeps the last decoder stage (256x256) and everything after it float.
LAST_STAGE = [".*BasicDecBlk_decoder_block1.*", ".*SimpleConvs_ipt_blk1.*", ".*SimpleConvs_ipt_blk2.*",
              ".*Sequential_conv_out1.*", "output_image.*"]
# The int8-decoder file keeps the Swin backbone float, int8-backbone keeps everything but the backbone float.
BACKBONE = ".*SwinTransformer_bb.*"
NOT_BACKBONE = "^(?!.*SwinTransformer_bb).*"


def to_float_tflite(net, path):
    """BiRefNet -> float32 TFLite via litert-torch, input `input_image` [1,3,1024,1024] NCHW, output `output_image`."""
    import torch, litert_torch
    prepare_for_litert(net)
    m = litert_torch.convert(Final(net).eval(), sample_kwargs={"input_image": torch.zeros(1, 3, SIZE, SIZE)})
    m.export(path)
    embedding_to_gather(path)


def embedding_to_gather(path):
    """Rewrites each EMBEDDING_LOOKUP(ids, table) as GATHER(table, ids, axis 0): the same for 1-D ids, and GATHER
    is an op LiteRT's GPU delegate takes (with runtime indices), EMBEDDING_LOOKUP is not. litert-torch lowers
    `F.embedding` to the former; indexing (`table[ids]`) lowers to GATHER_ND plus bounds checks."""
    import flatbuffers
    from ai_edge_litert import schema_py_generated as S
    buf = open(path, "rb").read()
    m = S.ModelT.InitFromObj(S.Model.GetRootAsModel(buf, 0))
    for b in m.buffers:  # constants stored after the flatbuffer: inline them before repacking
        if b.size:
            b.data = np.frombuffer(buf, np.uint8, int(b.size), int(b.offset))
            b.offset = b.size = 0
    code = lambda oc: max(oc.builtinCode, oc.deprecatedBuiltinCode)
    emb = [i for i, oc in enumerate(m.operatorCodes) if code(oc) == S.BuiltinOperator.EMBEDDING_LOOKUP]
    if not emb:
        return
    gather = next((i for i, oc in enumerate(m.operatorCodes) if code(oc) == S.BuiltinOperator.GATHER), None)
    if gather is None:
        oc = S.OperatorCodeT()
        oc.builtinCode = oc.deprecatedBuiltinCode = S.BuiltinOperator.GATHER
        oc.version = 1
        m.operatorCodes.append(oc)
        gather = len(m.operatorCodes) - 1
    for g in m.subgraphs:
        for op in g.operators:
            if op.opcodeIndex in emb:
                ids, table = op.inputs
                assert len(g.tensors[ids].shape) == 1, "only 1-D lookups are a GATHER"
                op.opcodeIndex, op.inputs = gather, [table, ids]
                op.builtinOptionsType = S.BuiltinOptions.GatherOptions
                op.builtinOptions = S.GatherOptionsT()
                op.builtinOptions.axis, op.builtinOptions.batchDims = 0, 0
    b = flatbuffers.Builder(1 << 20)
    b.Finish(m.Pack(b), b"TFL3")
    open(path, "wb").write(b.Output())


def convert(args):
    from ai_edge_quantizer import quantizer, recipe_manager, qtyping
    from ai_edge_quantizer.calibrator import CalibrationMode
    os.makedirs(args.out, exist_ok=True)
    float_model = os.path.join(args.out, "birefnet-fp32.tflite")
    if not os.path.exists(float_model):  # 4 minutes; delete the file to redo it
        to_float_tflite(net_from(args), float_model)
    print("wrote birefnet-fp32.tflite", os.path.getsize(float_model), "bytes", flush=True)

    def write(q, name, cal=None):
        path = os.path.join(args.out, name)
        if os.path.exists(path):  # delete a file to redo it
            return
        # The quantizer checks the calibration covers every tensor with an interpreter that keeps them all (45 GB);
        # the same check without it:
        assert not cal or all(cal.values()), "tensors without calibration ranges"
        q._ensure_model_qsv_sufficient = lambda _: None
        q.quantize(cal, enable_progress_bar=False, enable_progress_report=False).export_model(path, overwrite=True)
        print("wrote", name, os.path.getsize(path), "bytes", flush=True)

    fp16 = recipe_manager.RecipeManager()
    fp16.add_weight_only_config(regex=".*", operation_name=qtyping.TFLOperationName.ALL_SUPPORTED, num_bits=16,
                                algorithm_key="float_casting")
    write(quantizer.Quantizer(float_model, fp16.get_quantization_recipe()), "birefnet-fp16.tflite")

    # int8 weights, float compute: the weights are dequantized when the model loads, so it only saves download size.
    wo = recipe_manager.RecipeManager()
    wo.add_weight_only_config(regex=".*", operation_name=qtyping.TFLOperationName.ALL_SUPPORTED, num_bits=8,
                              algorithm_key="min_max_uniform_quantize")
    write(quantizer.Quantizer(float_model, wo.get_quantization_recipe()), "birefnet-int8-weights.tflite")

    # Static int8 variants share one calibration. The default calibration keeps every tensor (45 GB here); the
    # profiler mode only tracks min/max per tensor.
    static = {"birefnet-int8.tflite": KEEP_FLOAT,
              "birefnet-int8-mixed.tflite": KEEP_FLOAT + LAST_STAGE,
              "birefnet-int8-decoder.tflite": KEEP_FLOAT + [BACKBONE],
              "birefnet-int8-backbone.tflite": KEEP_FLOAT + [NOT_BACKBONE]}
    static = {k: v for k, v in static.items() if not os.path.exists(os.path.join(args.out, k))}
    if static:
        files = photo_files(args.photo_dir, PHOTOS["calib"][:args.calib])
        q = quantizer.Quantizer(float_model, static_recipe(KEEP_FLOAT))
        cal = q.calibrate({SIGNATURE: [{"input_image": load_photo(f)} for f in files]}, num_threads=4,
                          mode=CalibrationMode.CALIBRATION_PROFILER_BASED)
        for name, keep in static.items():
            write(quantizer.Quantizer(float_model, static_recipe(keep)), name, cal)


def static_recipe(keep_float=()):
    sys.path.insert(0, HERE)
    import isnet_litert
    return isnet_litert.static_recipe(keep_float)


# ---------------------------------------------------------------- eval

def references(args, files):
    """The PyTorch model's logits per photo (torchvision deform conv), cached in --work/refs (about 40 s a photo)."""
    import torch
    torch.set_num_threads(4)
    d = os.path.join(args.work, "refs")
    os.makedirs(d, exist_ok=True)
    paths = [os.path.join(d, os.path.basename(f)[:-4] + ".npy") for f in files]
    if not all(os.path.exists(p) for p in paths):
        net = Original(net_from(args))
        for f, p in zip(files, paths):
            if not os.path.exists(p):
                with torch.no_grad():
                    np.save(p, net(torch.from_numpy(load_photo(f))).numpy().reshape(SIZE, SIZE))
    return [np.load(p) for p in paths]


def interpreter(path, threads=4):
    """LiteRT's Python interpreter with XNNPACK, one delegate node per op: fused XNNPACK partitions each keep their
    own buffers, which for BiRefNet's hundreds of partitions (split at the ops XNNPACK does not take, such as
    GATHER) needed over 5 GB and swapped on this 11 GB machine; unfused it peaks at about 3 GB."""
    from ai_edge_litert.interpreter import Interpreter
    it = Interpreter(model_path=path, num_threads=threads, experimental_disable_delegate_node_fusion=True)
    it.allocate_tensors()
    return it


def score(run, files, refs, name, size):
    ious, maes, ts = [], [], []
    for f, ref in zip(files, refs):
        x = load_photo(f)
        t = time.perf_counter()
        y = run(x)
        ts.append(time.perf_counter() - t)
        y, r = sigmoid(y.reshape(SIZE, SIZE)), sigmoid(ref)
        a, b = y >= 0.5, r >= 0.5
        ious.append(float((a & b).sum() / max((a | b).sum(), 1)))
        maes.append(float(np.abs(y - r).mean()))
    w = int(np.argmin(ious))
    return dict(file=name, bytes=size, mean_iou=float(np.mean(ious)), worst_iou=ious[w],
                worst_photo=os.path.basename(files[w])[:12], mae=float(np.mean(maes)), worst_mae=max(maes),
                ms_per_run=1000 * float(np.median(ts[1:])))


def evaluate(args):
    files = photo_files(args.photo_dir, [e["id"] for e in PHOTOS["eval"]])
    refs = references(args, files)
    rows = []
    onnx = os.path.join(args.out, "birefnet-lite.onnx")
    if os.path.exists(onnx):
        import onnxruntime as ort
        so = ort.SessionOptions()
        so.intra_op_num_threads = 4
        s = ort.InferenceSession(onnx, so, providers=["CPUExecutionProvider"])
        rows.append(score(lambda x: s.run(["output_image"], {"input_image": x})[0], files, refs,
                          "birefnet-lite.onnx", os.path.getsize(onnx)))
        del s
    for p in sorted(glob.glob(os.path.join(args.out, "birefnet-*.tflite"))):
        it = interpreter(p)
        i, o = it.get_input_details()[0]["index"], it.get_output_details()[0]["index"]

        def run(x):
            it.set_tensor(i, x)
            it.invoke()
            return it.get_tensor(o)
        rows.append(score(run, files, refs, os.path.basename(p), os.path.getsize(p)))
        print(rows[-1], flush=True)
        del it
    print("| file | MB | mean IoU | worst IoU (photo) | MAE | worst MAE | ms/run |\n|---|---|---|---|---|---|---|")
    for r in rows:
        print(f"| {r['file']} | {r['bytes'] / 1e6:.1f} | {r['mean_iou']:.4f} | {r['worst_iou']:.3f} ({r['worst_photo']}) | "
              f"{r['mae']:.4f} | {r['worst_mae']:.4f} | {r['ms_per_run']:.0f} |")
    json.dump(rows, open(os.path.join(args.out, "birefnet-eval.json"), "w"), indent=1)


def write_reference(args):
    """The PyTorch model's mask (sigmoid) for one photo, raw little-endian f32 [1024*1024], for prism-ml's
    real_tflite_model test."""
    import torch
    with torch.no_grad():
        y = Original(net_from(args))(torch.from_numpy(load_photo(args.photo))).numpy()
    sigmoid(y).astype("<f4").tofile(args.mask)


# ---------------------------------------------------------------- onnx

def export_onnx(args):
    """BiRefNet -> ONNX for desktop: torchvision's deform_conv2d as ONNX's own DeformConv (opset 19) instead of the
    ~16k gather/scatter nodes of the upstream export; only the final logit map is returned."""
    import torch
    from torch.onnx import register_custom_op_symbolic
    from torch.onnx import symbolic_helper as sh

    @sh.parse_args("v", "v", "v", "v", "v", "i", "i", "i", "i", "i", "i", "i", "i", "b")
    def deform_conv2d(g, inp, weight, offset, mask, bias, sh_, sw, ph, pw, dh, dw, n_wg, n_og, use_mask):
        kh, kw = sh._get_tensor_sizes(weight)[2:]
        ins = [inp, weight, offset, bias] + ([mask] if use_mask else [])
        return g.op("DeformConv", *ins, dilations_i=[dh, dw], group_i=n_wg, kernel_shape_i=[kh, kw],
                    offset_group_i=n_og, pads_i=[ph, pw, ph, pw], strides_i=[sh_, sw])

    register_custom_op_symbolic("torchvision::deform_conv2d", deform_conv2d, 19)
    with torch.no_grad():
        torch.onnx.export(Original(net_from(args)), torch.randn(1, 3, SIZE, SIZE), args.onnx, opset_version=19,
                          input_names=["input_image"], output_names=["output_image"], dynamo=False)
    print("wrote", args.onnx, os.path.getsize(args.onnx), "bytes")


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(required=True)
    for name, fn in (("convert", convert), ("eval", evaluate)):
        p = sub.add_parser(name)
        p.add_argument("repo", help="BiRefNet checkout")
        p.add_argument("weights", help="BiRefNet-general-bb_swin_v1_tiny-epoch_232.pth")
        p.add_argument("photo_dir")
        p.add_argument("--out", default="target/models")
        p.add_argument("--work", default="target/models/.work", help="scratch dir (cached references)")
        p.add_argument("--calib", type=int, default=32, help="calibration photos")
        p.set_defaults(fn=fn)
    p = sub.add_parser("reference", help="the PyTorch model's mask for one photo, for the Rust test")
    for a in ("repo", "weights", "photo", "mask"):
        p.add_argument(a)
    p.set_defaults(fn=write_reference)
    p = sub.add_parser("onnx", help="the desktop ONNX with native DeformConv")
    for a in ("repo", "weights", "onnx"):
        p.add_argument(a)
    p.set_defaults(fn=export_onnx)
    a = ap.parse_args()
    a.fn(a)
