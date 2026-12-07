"""Converts IS-Net (isnet-general-use.onnx) to LiteRT (.tflite) files and measures what each loses.

Files written to --out (default target/models), all with float32 input `input_image` [1,3,1024,1024]
(NCHW, RGB, (x/255 - 0.5)) and float32 output `output_image` [1,1,1024,1024], same as the ONNX model:
  isnet-fp32.tflite         reference
  isnet-fp16.tflite         fp16 weights (GPU)
  isnet-int8.tflite         full-integer static, per-channel int8 weights, int8 activations, Q/DQ at the edges (NPU)
  isnet-int8-mixed.tflite   as int8, but the last decoder stage and the output head stay float (more accurate)
  isnet-int8-dynamic.tflite dynamic-range int8 weights, float activations (CPU)

Setup (Python 3.12; the install order matters, ai-edge-quantizer moves ai-edge-litert to 2.3.0, which onnx2tf
accepts and which produces byte-identical output):
  uv venv --python 3.12 .venv-litert && . .venv-litert/bin/activate
  uv pip install onnx2tf==2.6.9 tensorflow==2.22.0 tf-keras==2.22.0 pillow==13.0.0
  uv pip install ai-edge-quantizer==0.10.1
  # resolves to: onnx==1.20.1 onnxruntime==1.26.0 onnxsim==0.6.5 numpy==2.2.6 ai-edge-litert==2.3.0 flatbuffers==25.12.19

Run (the ONNX is https://github.com/danielgatis/rembg/releases/download/v0.0.0/isnet-general-use.onnx,
sha256 60920e99c45464f2ba57bee2ad08c919a52bbf852739e96947fbb4358c0d964a):
  python models/export/isnet_litert.py fetch  photos/                 # COCO val2017 photos, ids in isnet_litert_photos.json
  python models/export/isnet_litert.py convert isnet-general-use.onnx photos/   # ~10 min, mostly int8 calibration
  python models/export/isnet_litert.py eval    isnet-general-use.onnx photos/   # accuracy study, needs convert first
Photos are never committed. Study: docs/research/ai-mask-models.md, section 9.
"""
import argparse, glob, json, os, sys, time, urllib.request
import numpy as np
from PIL import Image

HERE = os.path.dirname(os.path.abspath(__file__))
PHOTOS = json.load(open(os.path.join(HERE, "isnet_litert_photos.json")))
SIZE = 1024
SIGNATURE = "serving_default"
# onnx2tf names tensors after ONNX nodes, so these regexes pick the final side conv, its resize to 1024 and the
# sigmoid (head), and every tensor of the last decoder stage (stage1d, runs at 512x512 with 64 channels).
HEAD = ["wa/side1.*", "wa/Resize_5.*", "output_image"]
LAST_STAGE = ["wa/stage1d/.*"]


def load_photo(path):
    """Photo -> model input [1,3,1024,1024]: RGB, bilinear squash to 1024x1024, /255, minus 0.5 (std 1)."""
    im = Image.open(path).convert("RGB").resize((SIZE, SIZE), Image.BILINEAR)
    return (np.asarray(im, np.float32) / 255.0 - 0.5).transpose(2, 0, 1)[None].copy()


def photo_files(photo_dir, ids):
    return [os.path.join(photo_dir, f"{i:012d}.jpg") for i in ids]


# ---------------------------------------------------------------- fetch

def fetch(args):
    os.makedirs(args.photo_dir, exist_ok=True)
    ids = [e["id"] for e in PHOTOS["eval"]] + PHOTOS["calib"]
    for i in ids:
        p = os.path.join(args.photo_dir, f"{i:012d}.jpg")
        if not os.path.exists(p):
            urllib.request.urlretrieve(f"http://images.cocodataset.org/val2017/{i:012d}.jpg", p)
    print(f"{len(ids)} photos in {args.photo_dir}")


# ---------------------------------------------------------------- convert

def to_float_tflite(onnx_path, work):
    """ONNX -> float32 TFLite via onnx2tf. Keeps the NCHW input (one transpose in the graph); the output comes
    out NHWC [1,1024,1024,1], which `nchw_output` turns back into [1,1,1024,1024]."""
    import onnx, subprocess
    main = os.path.join(work, "isnet-main.onnx")
    # the ONNX has 12 outputs; only output_image (the final map) is used, which drops the other side maps
    onnx.utils.extract_model(onnx_path, main, ["input_image"], ["output_image"])
    env = dict(os.environ, PATH=os.path.dirname(sys.executable) + os.pathsep + os.environ["PATH"],
               CUDA_VISIBLE_DEVICES="-1", TF_CPP_MIN_LOG_LEVEL="2")  # onnx2tf shells out to the onnxsim binary
    subprocess.run([sys.executable, "-m", "onnx2tf", "-i", main, "-o", os.path.join(work, "onnx2tf"), "-b", "1",
                    "-kat", "input_image"], check=True, env=env)
    return os.path.join(work, "onnx2tf", "isnet-main_float32.tflite")


def nchw_output(src, dst, name="output_image"):
    """Appends a RESHAPE so the output is [1,1,H,W] named `name`. With one channel NHWC and NCHW have the same
    memory layout, so this only changes the declared shape. Also inlines the quantizer's external buffers."""
    import flatbuffers
    from ai_edge_litert import schema_py_generated as S
    buf = bytearray(open(src, "rb").read())
    m = S.ModelT.InitFromObj(S.Model.GetRootAsModel(buf, 0))
    for b in m.buffers:  # the quantizer stores big constants after the flatbuffer; inline them before repacking
        if b.size:
            b.data = np.frombuffer(buf, np.uint8, int(b.size), int(b.offset))
            b.offset = b.size = 0
    g = m.subgraphs[0]
    old = g.outputs[0]
    n, h, w, c = g.tensors[old].shape
    assert c == 1, "NHWC and NCHW only share a memory layout for one channel"
    g.tensors[old].name = b"output_image_nhwc"
    m.buffers.append(S.BufferT())
    m.buffers[-1].data = np.array([n, c, h, w], np.int32).tobytes()
    shape_t = S.TensorT()
    shape_t.shape, shape_t.type, shape_t.buffer, shape_t.name = [4], S.TensorType.INT32, len(m.buffers) - 1, b"output_image_nchw_shape"
    out_t = S.TensorT()
    out_t.shape, out_t.type, out_t.buffer, out_t.name = [n, c, h, w], g.tensors[old].type, 0, name.encode()
    g.tensors += [shape_t, out_t]
    code = next((i for i, oc in enumerate(m.operatorCodes)
                 if max(oc.builtinCode, oc.deprecatedBuiltinCode) == S.BuiltinOperator.RESHAPE), None)
    if code is None:
        oc = S.OperatorCodeT()
        oc.builtinCode = oc.deprecatedBuiltinCode = S.BuiltinOperator.RESHAPE
        oc.version = 1
        m.operatorCodes.append(oc)
        code = len(m.operatorCodes) - 1
    op = S.OperatorT()
    op.opcodeIndex, op.inputs, op.outputs = code, [old, len(g.tensors) - 2], [len(g.tensors) - 1]
    op.builtinOptionsType = S.BuiltinOptions.ReshapeOptions
    op.builtinOptions = S.ReshapeOptionsT()
    op.builtinOptions.newShape = [n, c, h, w]
    g.operators.append(op)
    g.outputs = [len(g.tensors) - 1]
    for sig in m.signatureDefs or []:
        for t in sig.outputs:
            if t.tensorIndex == old:
                t.tensorIndex, t.name = len(g.tensors) - 1, name.encode()
    b = flatbuffers.Builder(1 << 20)
    b.Finish(m.Pack(b), b"TFL3")
    open(dst, "wb").write(b.Output())


def static_recipe(keep_float=()):
    """Full-integer recipe: int8 per-channel symmetric weights, int8 per-tensor asymmetric activations, min/max
    calibration. INPUT/OUTPUT stay float, so the quantizer puts QUANTIZE/DEQUANTIZE in the graph. Tensors whose
    name matches a `keep_float` regex stay float."""
    t = lambda sym, gran: {"num_bits": 8, "symmetric": sym, "granularity": gran, "dtype": "INT"}
    r = [{"regex": ".*", "operation": "*", "algorithm_key": "min_max_uniform_quantize",
          "op_config": {"activation_tensor_config": t(False, "TENSORWISE"), "weight_tensor_config": t(True, "CHANNELWISE"),
                        "compute_precision": "INTEGER", "explicit_dequantize": False, "skip_checks": False,
                        "min_weight_elements": 0}}]
    r += [{"regex": ".*", "operation": op, "algorithm_key": "no_quantize"} for op in ("INPUT", "OUTPUT")]
    r += [{"regex": rx, "operation": "*", "algorithm_key": "no_quantize"} for rx in keep_float]
    return r


def convert(args):
    from ai_edge_quantizer import quantizer, recipe, recipe_manager, qtyping
    os.makedirs(args.out, exist_ok=True)
    os.makedirs(args.work, exist_ok=True)
    float_model = to_float_tflite(args.onnx, args.work)

    def write(q, name, cal=None):
        tmp = os.path.join(args.work, name)
        q.quantize(cal, enable_progress_bar=False, enable_progress_report=False).export_model(tmp, overwrite=True)
        nchw_output(tmp, os.path.join(args.out, name))
        print("wrote", name, os.path.getsize(os.path.join(args.out, name)), "bytes", flush=True)

    nchw_output(float_model, os.path.join(args.out, "isnet-fp32.tflite"))
    fp16 = recipe_manager.RecipeManager()
    fp16.add_weight_only_config(regex=".*", operation_name=qtyping.TFLOperationName.ALL_SUPPORTED, num_bits=16,
                                algorithm_key="float_casting")
    write(quantizer.Quantizer(float_model, fp16.get_quantization_recipe()), "isnet-fp16.tflite")
    write(quantizer.Quantizer(float_model, recipe.dynamic_wi8_afp32()), "isnet-int8-dynamic.tflite")

    # one calibration pass serves both static recipes; min/max over the photos, ~3.5 s per photo on 4 threads
    files = photo_files(args.photo_dir, PHOTOS["calib"])
    q = quantizer.Quantizer(float_model, static_recipe())
    cal = q.calibrate({SIGNATURE: [{"input_image": load_photo(f)} for f in files]}, num_threads=4)
    write(q, "isnet-int8.tflite", cal)
    write(quantizer.Quantizer(float_model, static_recipe(HEAD + LAST_STAGE)), "isnet-int8-mixed.tflite", cal)


# ---------------------------------------------------------------- eval

def reference(onnx_path, files):
    """ONNX Runtime on CPU, output 0, min-max normalised to 0..1 as the app does."""
    import onnxruntime as ort
    so = ort.SessionOptions()
    so.intra_op_num_threads = 4
    s = ort.InferenceSession(onnx_path, so, providers=["CPUExecutionProvider"])
    out, ts = [], []
    for f in files:
        x = load_photo(f)
        t = time.perf_counter()
        y = s.run(["output_image"], {"input_image": x})[0].reshape(SIZE, SIZE)
        ts.append(time.perf_counter() - t)
        out.append(((y - y.min()) / (y.max() - y.min())).astype(np.float32))
    return out, float(np.median(ts))


def run_variant(path, files, refs, threads=4):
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
        y = it.get_tensor(o["index"]).reshape(SIZE, SIZE)
        y = (y - y.min()) / max(float(y.max() - y.min()), 1e-9)
        a, b = y >= 0.5, ref >= 0.5
        ious.append(float((a & b).sum() / max((a | b).sum(), 1)))
        maes.append(float(np.abs(y - ref).mean()))
    w = int(np.argmin(ious))
    return dict(file=os.path.basename(path), bytes=os.path.getsize(path), mean_iou=float(np.mean(ious)), worst_iou=ious[w],
                worst_photo=os.path.basename(files[w])[:12], mae=float(np.mean(maes)), worst_mae=max(maes),
                ms_per_run=1000 * float(np.median(ts[1:])), threads=threads)


def evaluate(args):
    files = photo_files(args.photo_dir, [e["id"] for e in PHOTOS["eval"]])
    refs, ort_t = reference(args.onnx, files)
    print(f"onnxruntime reference: {1000 * ort_t:.0f} ms per run (4 threads)")
    rows = [run_variant(p, files, refs) for p in sorted(glob.glob(os.path.join(args.out, "isnet-*.tflite")))]
    print("| file | MB | mean IoU | worst IoU (photo) | MAE | ms/run |\n|---|---|---|---|---|---|")
    for r in rows:
        print(f"| {r['file']} | {r['bytes'] / 1e6:.1f} | {r['mean_iou']:.4f} | {r['worst_iou']:.3f} ({r['worst_photo']}) | "
              f"{r['mae']:.4f} | {r['ms_per_run']:.0f} |")
    json.dump(rows, open(os.path.join(args.out, "isnet-eval.json"), "w"), indent=1)


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    sub = ap.add_subparsers(required=True)
    p = sub.add_parser("fetch", help="download the study photos")
    p.add_argument("photo_dir")
    p.set_defaults(fn=fetch)
    for name, fn in (("convert", convert), ("eval", evaluate)):
        p = sub.add_parser(name)
        p.add_argument("onnx")
        p.add_argument("photo_dir")
        p.add_argument("--out", default="target/models")
        p.add_argument("--work", default="target/models/.work", help="scratch dir for intermediate files")
        p.set_defaults(fn=fn)
    a = ap.parse_args()
    a.fn(a)
