import argparse, json, os, pickle, sys, time
from typing import Callable, NamedTuple

HERE = os.path.dirname(os.path.abspath(__file__))
sys.path.insert(0, HERE)
import isnet_litert as il
import numpy as np
from ai_edge_litert import schema_py_generated as S

DESCRIPTION = "IS-Net int8 on the MediaTek NPU: builds the study's candidate files and checks them on the host CPU."
CANDIDATES = """\
candidate files (hosted on the pre-release models-isnet-npu-1) and what makes them:
  isnet-int8-zp.tflite       isnet-int8 + edit zp
  isnet-int8-zp-dq.tflite    isnet-int8 + edit zp dq
  isnet-int8-zp-norq.tflite  isnet-int8 + edit zp norq
  isnet-uint8-norq.tflite    quantize int8pt + edit norq uint8
  isnet-a16w8.tflite         quantize a16w8
  isnet-int8-mt6991.tflite   isnet-int8 compiled ahead of time (litert_aot_mediatek.sh)
isnet-int8 and isnet-fp32 come from isnet_litert.py convert (release models-isnet-litert-1)."""

OPS = {v: k for k, v in S.BuiltinOperator.__dict__.items() if not k.startswith("_")}
SAME_SCALE = {"CONCATENATION", "MAX_POOL_2D", "RESIZE_BILINEAR", "PAD", "TRANSPOSE", "RESHAPE"}
ZERO_POINT_THE_MEDIATEK_PLUGIN_TAKES_FOR_SYMMETRIC = 0
CLOSEST_ZERO_POINT_IT_TAKES_FOR_ASYMMETRIC = -1
INT8_TO_UINT8_OFFSET = 128
MASK_THRESHOLD = 0.5

def opname(m, op):
    c = m.operatorCodes[op.opcodeIndex]; return OPS[max(c.builtinCode, c.deprecatedBuiltinCode)]

def is_const(m, t): return m.buffers[t.buffer].data is not None and len(m.buffers[t.buffer].data) > 0

def per_tensor(t):
    q = t.quantization
    return q is not None and q.scale is not None and len(q.scale) == 1

def activations(m, g, types=(S.TensorType.INT8,)):
    return [i for i, t in enumerate(g.tensors) if t.type in types and per_tensor(t) and not is_const(m, t)]

def move_zero_points_off_zero(m):
    g = m.subgraphs[0]; n = 0
    for i in activations(m, g):
        q = g.tensors[i].quantization
        if q.zeroPoint[0] == ZERO_POINT_THE_MEDIATEK_PLUGIN_TAKES_FOR_SYMMETRIC:
            q.zeroPoint = np.array([CLOSEST_ZERO_POINT_IT_TAKES_FOR_ASYMMETRIC], np.int64); n += 1
    print(f"zp: {n} tensors moved from zero point 0 to -1")

def remove_requantize_ops_by_sharing_scales(m):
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
        if z == ZERO_POINT_THE_MEDIATEK_PLUGIN_TAKES_FOR_SYMMETRIC: z = CLOSEST_ZERO_POINT_IT_TAKES_FOR_ASYMMETRIC
        for i in members:
            q = g.tensors[i].quantization
            if (float(q.scale[0]), int(q.zeroPoint[0])) != (s, z): changed += 1
            q.scale = np.array([s], np.float32); q.zeroPoint = np.array([z], np.int64)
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
    alias = {g.operators[k].outputs[0]: g.operators[k].inputs[0] for k in rq}
    g.operators = [op for k, op in enumerate(g.operators) if k not in set(rq)]
    for op in g.operators: op.inputs = [alias.get(i, i) for i in op.inputs]
    g.outputs = [alias.get(i, i) for i in g.outputs]
    print(f"norq: removed {len(rq)} requantize ops, {sum(len(v) > 1 for v in groups.values())} shared-scale groups, {changed} tensors re-scaled")

def int8_to_uint8(m):
    g = m.subgraphs[0]; na = nw = 0
    for t in g.tensors:
        if t.type != S.TensorType.INT8 or not per_tensor(t): continue
        q = t.quantization
        if is_const(m, t):
            assert int(q.zeroPoint[0]) == 0, "weights must be symmetric"
            b = m.buffers[t.buffer]
            b.data = (np.frombuffer(np.asarray(b.data, np.uint8).tobytes(), np.int8).astype(np.int16)
                      + INT8_TO_UINT8_OFFSET).astype(np.uint8)
            nw += 1
        else:
            na += 1
        q.zeroPoint = np.array([int(q.zeroPoint[0]) + INT8_TO_UINT8_OFFSET], np.int64)
        t.type = S.TensorType.UINT8
    left = [t.name for t in g.tensors if t.type == S.TensorType.INT8]
    assert not left, f"int8 tensors left (per-channel weights?): {left[:3]}"
    print(f"uint8: {na} activations, {nw} weight tensors")

def code(m, name):
    want = getattr(S.BuiltinOperator, name)
    return next(i for i, c in enumerate(m.operatorCodes) if max(c.builtinCode, c.deprecatedBuiltinCode) == want)

def split_requantize_into_dequantize_and_quantize(m):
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


class Edit(NamedTuple):
    apply: Callable
    effect: str


EDITS = {
    "zp": Edit(move_zero_points_off_zero, """\
int8 per-tensor activations with zero point 0 get zero point -1, same scale. The LiteRT 2.4.1 MediaTek
plugin maps zero point 0 to NEURON_TENSOR_QUANT8_SYMM instead of NEURON_TENSOR_QUANT8_ASYMM_SIGNED.
In IS-Net that is the input chain (QUANTIZE, TRANSPOSE, PAD)."""),
    "dq": Edit(split_requantize_into_dequantize_and_quantize, """\
each int8 to int8 QUANTIZE (a requantize) becomes DEQUANTIZE, then QUANTIZE. Same numbers, but QUANTIZE
reads a float, the only input NNAPI level 30 defines for it."""),
    "norq": Edit(remove_requantize_ops_by_sharing_scales, """\
removes the requantize ops instead: the tensors they or a same-scale op join share the union of their
ranges, and int32 conv biases are rescaled to match. Costs accuracy."""),
    "uint8": Edit(int8_to_uint8, """\
int8 activations and symmetric weights become uint8, zero point +128. Exact. Needs per-tensor weights:
TFLite has no uint8 per-channel conv."""),
}


def edits_help():
    lines = ["edits, applied in the order given:"]
    for name, edit in EDITS.items():
        first, *rest = edit.effect.split("\n")
        lines += [f"  {name:6}{first}", *(" " * 8 + line for line in rest)]
    return "\n".join(lines)


def edit(a):
    m = il.read_model_with_external_buffers_inlined(a.src)
    for e in a.edits:
        EDITS[e].apply(m)
    il.write_model(m, a.dst)



RECIPES = {
    "int8pt": il.static_recipe(weight_granularity="TENSORWISE"),
    "a16w8": il.static_recipe(activation_bits=16, symmetric_activations=True),
}
RECIPE_TO_CALIBRATE = "int8pt"


def cached_min_max_ranges_for_every_bit_width(a):
    from ai_edge_quantizer import quantizer
    cal_path = os.path.join(a.out, "cal.pkl")
    if os.path.exists(cal_path):
        return pickle.load(open(cal_path, "rb"))
    q = quantizer.Quantizer(a.fp32, RECIPES[RECIPE_TO_CALIBRATE])
    files = il.photo_files(a.photo_dir, il.PHOTOS["calib"])
    photos = il.CalibrationInputsLoadedOneAtATime(files, "input_image", il.load_photo)
    cal = q.calibrate({il.SIGNATURE: photos}, num_threads=4)
    pickle.dump(cal, open(cal_path, "wb"))
    return cal


def quantize(a):
    from ai_edge_quantizer import quantizer
    os.makedirs(a.out, exist_ok=True)
    cal = cached_min_max_ranges_for_every_bit_width(a)
    for name in a.recipes:
        p = os.path.join(a.out, f"isnet-{name}.tflite")
        (quantizer.Quantizer(a.fp32, RECIPES[name]).quantize(cal, enable_progress_bar=False, enable_progress_report=False)
         .export_model(p, overwrite=True))
        print("wrote", p, os.path.getsize(p), flush=True)



def evaluate(a):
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
            x, r = y >= MASK_THRESHOLD, ref >= MASK_THRESHOLD
            ious.append(float((x & r).sum() / max((x | r).sum(), 1)))
            maes.append(float(np.abs(y - ref).mean()))
            ts.append(dt)
        w = int(np.argmin(ious))
        print(json.dumps(dict(file=os.path.basename(p), bytes=os.path.getsize(p), n=len(ious),
                              mean_iou=round(float(np.mean(ious)), 4), worst_iou=round(ious[w], 3),
                              worst_photo=os.path.basename(files[w])[:12], mae=round(float(np.mean(maes)), 4),
                              ms=round(1000 * float(np.median(ts[1:] or ts))), threads=a.threads)), flush=True)


if __name__ == "__main__":
    layout = argparse.RawDescriptionHelpFormatter
    photo_dir_help = "folder that isnet_litert.py fetch filled"
    ap = argparse.ArgumentParser(description=DESCRIPTION, epilog=f"{CANDIDATES}\n\n{il.SETUP}", formatter_class=layout)
    sub = ap.add_subparsers(required=True)
    p = sub.add_parser("quantize", help="calibrate isnet-fp32 and write the RECIPES files (about 20 minutes)")
    p.add_argument("fp32", help="isnet-fp32.tflite"); p.add_argument("photo_dir", help=photo_dir_help)
    p.add_argument("out", help="folder for isnet-<recipe>.tflite and cal.pkl, the calibration every recipe shares")
    p.add_argument("recipes", nargs="+", choices=sorted(RECIPES),
                   help="int8pt: int8 with per-tensor weights; a16w8: int16 activations, per-channel int8 weights")
    p.set_defaults(fn=quantize)
    p = sub.add_parser("edit", help="apply graph edits to a quantized file", epilog=edits_help(), formatter_class=layout)
    p.add_argument("src"); p.add_argument("dst"); p.add_argument("edits", nargs="+", choices=list(EDITS))
    p.set_defaults(fn=edit)
    p = sub.add_parser("eval", help="host CPU IoU/MAE against isnet-fp32")
    p.add_argument("fp32", help="isnet-fp32.tflite"); p.add_argument("photo_dir", help=photo_dir_help)
    p.add_argument("cache", help=".npy file of isnet-fp32's masks, computed when it does not exist")
    p.add_argument("--n", type=int, default=30, help="use the first n eval photos (default: %(default)s)")
    p.add_argument("--threads", type=int, default=4)
    p.add_argument("files", nargs="+", help=".tflite files to compare")
    p.set_defaults(fn=evaluate)
    a = ap.parse_args()
    a.fn(a)
