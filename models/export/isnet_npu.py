"""IS-Net int8 on the MediaTek NPU: builds the study's candidate files and checks them on the host CPU.

Files (docs/research/ai-mask-models.md, section 12; hosted on the pre-release models-isnet-npu-1):
  isnet-int8-zp.tflite         isnet-int8 + edit zp
  isnet-int8-zp-dq.tflite      isnet-int8 + edits zp, dq
  isnet-int8-zp-norq.tflite    isnet-int8 + edits zp, norq
  isnet-uint8-norq.tflite      quantize int8pt + edits norq, uint8
  isnet-a16w8.tflite           quantize a16w8
  isnet-int8-mt6991.tflite     isnet-int8 compiled ahead of time (litert_aot_mediatek.sh)
isnet-int8 and isnet-fp32 are the files from section 9 (release models-isnet-litert-1).

Setup: the section 9 venv (isnet_litert.py header: ai-edge-quantizer 0.10.1, ai-edge-litert 2.3.0).
Run:
  python models/export/isnet_npu.py quantize isnet-fp32.tflite photos/ out/ int8pt a16w8  # ~20 min calibration
  python models/export/isnet_npu.py edit isnet-int8.tflite out/isnet-int8-zp-dq.tflite zp dq
  python models/export/isnet_npu.py edit out/isnet-int8pt.tflite out/isnet-uint8-norq.tflite norq uint8
  python models/export/isnet_npu.py eval isnet-fp32.tflite photos/ out/ref.npy out/isnet-int8-zp.tflite ...

Edits, applied in order:
  zp    int8 per-tensor activations with zero point 0 get zero point -1 (same scale). The LiteRT 2.4.1
        MediaTek plugin maps an int8 per-tensor tensor with zero point 0 to NEURON_TENSOR_QUANT8_SYMM instead
        of NEURON_TENSOR_QUANT8_ASYMM_SIGNED. In IS-Net that is the input chain (QUANTIZE, TRANSPOSE, PAD).
  dq    each int8->int8 QUANTIZE (requantize) becomes DEQUANTIZE -> float -> QUANTIZE. Same numbers, but no
        QUANTIZE with a quantized input, which NNAPI-level-30 QUANTIZE does not define (input must be float).
  norq  removes the requantize ops instead: tensors joined by a requantize or a same-scale op (CONCATENATION,
        MAX_POOL_2D, RESIZE_BILINEAR, PAD, TRANSPOSE, RESHAPE) share one scale/zero point, the union of their
        ranges; convs reading a re-scaled tensor get their int32 bias rescaled. Costs accuracy.
  uint8 int8 activations -> uint8 (zero point +128), int8 per-tensor symmetric weights -> uint8 zero point 128.
        Exact. Needs per-tensor weights (TFLite has no uint8 per-channel conv).
"""
import argparse, json, os, pickle, sys, time
import numpy as np, flatbuffers
from ai_edge_litert import schema_py_generated as S

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import isnet_litert as il  # noqa: E402

# ---------------------------------------------------------------- graph edits

OPS = {v: k for k, v in S.BuiltinOperator.__dict__.items() if not k.startswith("_")}
SAME_SCALE = {"CONCATENATION", "MAX_POOL_2D", "RESIZE_BILINEAR", "PAD", "TRANSPOSE", "RESHAPE"}

def load(path):
    buf = open(path, "rb").read()
    m = S.ModelT.InitFromObj(S.Model.GetRootAsModel(buf, 0))
    for b in m.buffers:  # inline the quantizer's external buffers
        if b.size:
            b.data = np.frombuffer(buf, np.uint8, int(b.size), int(b.offset)); b.offset = b.size = 0
    return m

def save(m, path):
    b = flatbuffers.Builder(1 << 20); b.Finish(m.Pack(b), b"TFL3"); open(path, "wb").write(b.Output())

def opname(m, op):
    c = m.operatorCodes[op.opcodeIndex]; return OPS[max(c.builtinCode, c.deprecatedBuiltinCode)]

def is_const(m, t): return m.buffers[t.buffer].data is not None and len(m.buffers[t.buffer].data) > 0

def per_tensor(t):
    q = t.quantization
    return q is not None and q.scale is not None and len(q.scale) == 1

def activations(m, g, types=(S.TensorType.INT8,)):
    return [i for i, t in enumerate(g.tensors) if t.type in types and per_tensor(t) and not is_const(m, t)]

def zp(m):
    g = m.subgraphs[0]; n = 0
    for i in activations(m, g):
        q = g.tensors[i].quantization
        if q.zeroPoint[0] == 0:
            q.zeroPoint = np.array([-1], np.int64); n += 1
    print(f"zp: {n} tensors moved from zero point 0 to -1")

def norq(m):
    g = m.subgraphs[0]
    act = set(activations(m, g))
    parent = {i: i for i in act}
    def find(i):
        while parent[i] != i: parent[i] = parent[parent[i]]; i = parent[i]
        return i
    def union(a, b): parent[find(a)] = find(b)
    rq = []
    for k, op in enumerate(g.operators):
        n = opname(m, op)
        ins = [i for i in op.inputs if i in act]
        if n == "QUANTIZE" and ins and op.outputs[0] in act:
            rq.append(k); union(ins[0], op.outputs[0])
        elif n in SAME_SCALE:
            for i in ins: union(i, op.outputs[0])
    groups = {}
    for i in act: groups.setdefault(find(i), []).append(i)
    changed = 0
    old = {i: float(g.tensors[i].quantization.scale[0]) for i in act}
    for members in groups.values():
        if len(members) == 1: continue
        lo = min(float(g.tensors[i].quantization.scale[0]) * (-128 - int(g.tensors[i].quantization.zeroPoint[0])) for i in members)
        hi = max(float(g.tensors[i].quantization.scale[0]) * (127 - int(g.tensors[i].quantization.zeroPoint[0])) for i in members)
        lo, hi = min(lo, 0.0), max(hi, 0.0)
        s = (hi - lo) / 255.0
        z = int(np.clip(round(-128 - lo / s), -128, 127))
        if z == 0: z = -1  # keep clear of the plugin's QUANT8_SYMM mapping (edit zp)
        for i in members:
            q = g.tensors[i].quantization
            if (float(q.scale[0]), int(q.zeroPoint[0])) != (s, z): changed += 1
            q.scale = np.array([s], np.float32); q.zeroPoint = np.array([z], np.int64)
    # a conv's int32 bias has scale s_in * s_w, so a conv whose input scale changed needs its bias rescaled
    nb = 0
    for op in g.operators:
        if opname(m, op) not in ("CONV_2D", "DEPTHWISE_CONV_2D") or len(op.inputs) < 3 or op.inputs[2] < 0: continue
        i, bt = op.inputs[0], g.tensors[op.inputs[2]]
        if i not in act: continue
        f = old[i] / float(g.tensors[i].quantization.scale[0])
        if f == 1.0: continue
        buf = m.buffers[bt.buffer]
        assert bt.type == S.TensorType.INT32
        v = np.frombuffer(np.asarray(buf.data, np.uint8).tobytes(), np.int32).astype(np.float64)
        buf.data = np.frombuffer(np.clip(np.round(v * f), -2**31, 2**31 - 1).astype(np.int32).tobytes(), np.uint8)
        bt.quantization.scale = (np.asarray(bt.quantization.scale, np.float64) / f).astype(np.float32)
        nb += 1
    print(f"norq: rescaled {nb} conv biases")
    # drop the requantize ops; their consumers read the input instead
    alias = {g.operators[k].outputs[0]: g.operators[k].inputs[0] for k in rq}
    g.operators = [op for k, op in enumerate(g.operators) if k not in set(rq)]
    for op in g.operators: op.inputs = [alias.get(i, i) for i in op.inputs]
    g.outputs = [alias.get(i, i) for i in g.outputs]
    print(f"norq: removed {len(rq)} requantize ops, {sum(len(v) > 1 for v in groups.values())} shared-scale groups, {changed} tensors re-scaled")

def uint8(m):
    g = m.subgraphs[0]; na = nw = 0
    for t in g.tensors:
        if t.type != S.TensorType.INT8 or not per_tensor(t): continue
        q = t.quantization
        if is_const(m, t):
            assert int(q.zeroPoint[0]) == 0, "weights must be symmetric"
            b = m.buffers[t.buffer]
            b.data = (np.frombuffer(np.asarray(b.data, np.uint8).tobytes(), np.int8).astype(np.int16) + 128).astype(np.uint8)
            nw += 1
        else:
            na += 1
        q.zeroPoint = np.array([int(q.zeroPoint[0]) + 128], np.int64)
        t.type = S.TensorType.UINT8
    left = [t.name for t in g.tensors if t.type == S.TensorType.INT8]
    assert not left, f"int8 tensors left (per-channel weights?): {left[:3]}"
    print(f"uint8: {na} activations, {nw} weight tensors")

def code(m, name):
    want = getattr(S.BuiltinOperator, name)
    return next(i for i, c in enumerate(m.operatorCodes) if max(c.builtinCode, c.deprecatedBuiltinCode) == want)

def dq(m):
    g = m.subgraphs[0]; act = set(activations(m, g)); ops = []; n = 0
    for op in g.operators:
        if opname(m, op) == "QUANTIZE" and op.inputs[0] in act and op.outputs[0] in act:
            src = g.tensors[op.inputs[0]]
            t = S.TensorT(); t.shape, t.type, t.buffer = list(src.shape), S.TensorType.FLOAT32, 0
            t.name = src.name + b"_float"; g.tensors.append(t); f = len(g.tensors) - 1
            d = S.OperatorT(); d.opcodeIndex, d.inputs, d.outputs = code(m, "DEQUANTIZE"), [op.inputs[0]], [f]
            op.inputs = [f]; ops += [d, op]; n += 1
        else:
            ops.append(op)
    g.operators = ops
    print(f"dq: {n} requantize ops split into DEQUANTIZE + QUANTIZE")


EDITS = {"zp": zp, "dq": dq, "norq": norq, "uint8": uint8}


def edit(a):
    m = load(a.src)
    for e in a.edits:
        EDITS[e](m)
    save(m, a.dst)


# ---------------------------------------------------------------- quantize

def recipe(act_bits, act_sym, w_gran):
    """Static recipe as in isnet_litert.static_recipe, with the activation bits/symmetry and weight granularity
    as parameters. Float I/O (QUANTIZE/DEQUANTIZE at the edges)."""
    t = lambda bits, sym, gran: {"num_bits": bits, "symmetric": sym, "granularity": gran, "dtype": "INT"}
    r = [{"regex": ".*", "operation": "*", "algorithm_key": "min_max_uniform_quantize",
          "op_config": {"activation_tensor_config": t(act_bits, act_sym, "TENSORWISE"),
                        "weight_tensor_config": t(8, True, w_gran), "compute_precision": "INTEGER",
                        "explicit_dequantize": False, "skip_checks": False, "min_weight_elements": 0}}]
    return r + [{"regex": ".*", "operation": op, "algorithm_key": "no_quantize"} for op in ("INPUT", "OUTPUT")]


# int8pt: per-tensor int8 weights (input to the uint8 edit). a16w8: int16 activations (symmetric, the quantizer
# requires it), per-channel int8 weights.
RECIPES = {"int8pt": recipe(8, False, "TENSORWISE"), "a16w8": recipe(16, True, "CHANNELWISE")}


class Photos:
    """Calibration inputs, loaded one at a time (128 inputs of 12 MB each would hold 1.5 GB)."""
    def __init__(self, files): self.files = files
    def __len__(self): return len(self.files)
    def __iter__(self): return ({"input_image": il.load_photo(f)} for f in self.files)


def quantize(a):
    """One min/max calibration over the 128 calibration photos (cached in <out>/cal.pkl) serves every recipe:
    the ranges do not depend on the bit width."""
    from ai_edge_quantizer import quantizer
    os.makedirs(a.out, exist_ok=True)
    cal_path = os.path.join(a.out, "cal.pkl")
    if os.path.exists(cal_path):
        cal = pickle.load(open(cal_path, "rb"))
    else:
        q = quantizer.Quantizer(a.fp32, RECIPES["int8pt"])
        cal = q.calibrate({il.SIGNATURE: Photos(il.photo_files(a.photo_dir, il.PHOTOS["calib"]))}, num_threads=4)
        pickle.dump(cal, open(cal_path, "wb"))
    for name in a.recipes:
        p = os.path.join(a.out, f"isnet-{name}.tflite")
        (quantizer.Quantizer(a.fp32, RECIPES[name]).quantize(cal, enable_progress_bar=False, enable_progress_report=False)
         .export_model(p, overwrite=True))
        print("wrote", p, os.path.getsize(p), flush=True)


# ---------------------------------------------------------------- eval

def evaluate(a):
    """IoU at 0.5 and MAE against isnet-fp32.tflite (cached in `cache`) on the first n eval photos."""
    from ai_edge_litert.interpreter import Interpreter
    files = il.photo_files(a.photo_dir, [e["id"] for e in il.PHOTOS["eval"]])[: a.n]

    def run(path):
        it = Interpreter(model_path=path, num_threads=a.threads)
        it.allocate_tensors()
        i, o = it.get_input_details()[0], it.get_output_details()[0]
        for f in files:
            it.set_tensor(i["index"], il.load_photo(f))
            t = time.perf_counter()
            it.invoke()
            dt = time.perf_counter() - t
            y = it.get_tensor(o["index"]).reshape(il.SIZE, il.SIZE).astype(np.float32)
            yield (y - y.min()) / max(float(y.max() - y.min()), 1e-9), dt

    if os.path.exists(a.cache):
        refs = np.load(a.cache)
    else:
        refs = np.stack([y.astype(np.float16) for y, _ in run(a.fp32)])
        np.save(a.cache, refs)
    for p in a.files:
        ious, maes, ts = [], [], []
        for (y, dt), ref in zip(run(p), refs):
            ref = ref.astype(np.float32)
            x, r = y >= 0.5, ref >= 0.5
            ious.append(float((x & r).sum() / max((x | r).sum(), 1)))
            maes.append(float(np.abs(y - ref).mean()))
            ts.append(dt)
        w = int(np.argmin(ious))
        print(json.dumps(dict(file=os.path.basename(p), bytes=os.path.getsize(p), n=len(ious),
                              mean_iou=round(float(np.mean(ious)), 4), worst_iou=round(ious[w], 3),
                              worst_photo=os.path.basename(files[w])[:12], mae=round(float(np.mean(maes)), 4),
                              ms=round(1000 * float(np.median(ts[1:] or ts))), threads=a.threads)), flush=True)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(required=True)
    p = sub.add_parser("quantize", help="calibrate isnet-fp32 and write the RECIPES files")
    p.add_argument("fp32"); p.add_argument("photo_dir"); p.add_argument("out")
    p.add_argument("recipes", nargs="+", choices=sorted(RECIPES))
    p.set_defaults(fn=quantize)
    p = sub.add_parser("edit", help="apply graph edits to a quantized file")
    p.add_argument("src"); p.add_argument("dst"); p.add_argument("edits", nargs="+", choices=list(EDITS))
    p.set_defaults(fn=edit)
    p = sub.add_parser("eval", help="host CPU IoU/MAE against isnet-fp32")
    p.add_argument("fp32"); p.add_argument("photo_dir"); p.add_argument("cache")
    p.add_argument("--n", type=int, default=30); p.add_argument("--threads", type=int, default=4)
    p.add_argument("files", nargs="+")
    p.set_defaults(fn=evaluate)
    a = ap.parse_args()
    a.fn(a)
