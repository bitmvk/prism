import argparse, glob, json, os, sys, time, urllib.request

SETUP = """\
setup (Python 3.12, installed in this order: ai-edge-quantizer moves ai-edge-litert to 2.3.0, which onnx2tf accepts
and which produces byte-identical output):
  uv venv --python 3.12 .venv-litert && . .venv-litert/bin/activate
  uv pip install onnx2tf==2.6.9 tensorflow==2.22.0 tf-keras==2.22.0 pillow==13.0.0
  uv pip install ai-edge-quantizer==0.10.1
This resolves to onnx==1.20.1 onnxruntime==1.26.0 onnxsim==0.6.5 numpy==2.2.6 ai-edge-litert==2.3.0
flatbuffers==25.12.19."""

try:
    import numpy as np
    from PIL import Image
except ImportError as missing:
    sys.exit(f"{missing}\n{SETUP}")

HERE = os.path.dirname(os.path.abspath(__file__))
PHOTOS = json.load(open(os.path.join(HERE, "isnet_litert_photos.json")))
SIZE = 1024
SIGNATURE = "serving_default"
OUTPUT_HEAD_TENSORS = ["wa/side1.*", "wa/Resize_5.*", "output_image"]
LAST_DECODER_STAGE_TENSORS = ["wa/stage1d/.*"]
RGB = 3
INPUT_SHAPE_NCHW = (1, RGB, SIZE, SIZE)
INPUT_OFFSET = 0.5
MASK_THRESHOLD = 0.5
ONNX_URL = "https://github.com/danielgatis/rembg/releases/download/v0.0.0/isnet-general-use.onnx"
ONNX_SHA256 = "60920e99c45464f2ba57bee2ad08c919a52bbf852739e96947fbb4358c0d964a"
CONVERT_DETAILS = f"""\
Writes to --out, all with the ONNX model's input and output:
  isnet-fp32.tflite          reference
  isnet-fp16.tflite          fp16 weights (GPU)
  isnet-int8.tflite          full-integer static, int8 weights and activations, float at the edges (NPU)
  isnet-int8-mixed.tflite    as int8, but the last decoder stage and the output head stay float (more accurate)
  isnet-int8-dynamic.tflite  dynamic-range int8 weights, float activations (CPU)
The input is float32 `input_image` [1,{RGB},{SIZE},{SIZE}], NCHW RGB, x/255 - {INPUT_OFFSET}.
The output is float32 `output_image` [1,1,{SIZE},{SIZE}].
Takes about 10 minutes, mostly int8 calibration."""


def load_photo(path):
    im = Image.open(path).convert("RGB").resize((SIZE, SIZE), Image.BILINEAR)
    x = (np.asarray(im, np.float32) / 255.0 - INPUT_OFFSET).transpose(2, 0, 1)[None].copy()
    assert x.shape == INPUT_SHAPE_NCHW, f"the model input is {INPUT_SHAPE_NCHW}, not {x.shape}"
    return x


def photo_files(photo_dir, ids):
    return [os.path.join(photo_dir, f"{i:012d}.jpg") for i in ids]



class CalibrationInputsLoadedOneAtATime:
    def __init__(self, files, input_name, load): self.files, self.input_name, self.load = files, input_name, load
    def __len__(self): return len(self.files)
    def __iter__(self): return ({self.input_name: self.load(f)} for f in self.files)


def fetch(args):
    os.makedirs(args.photo_dir, exist_ok=True)
    ids = [e["id"] for e in PHOTOS["eval"]] + PHOTOS["calib"]
    for i in ids:
        p = os.path.join(args.photo_dir, f"{i:012d}.jpg")
        if not os.path.exists(p):
            urllib.request.urlretrieve(f"http://images.cocodataset.org/val2017/{i:012d}.jpg", p)
    print(f"{len(ids)} photos in {args.photo_dir}")



def onnx_to_float_tflite_with_nchw_input_and_nhwc_output(onnx_path, work):
    import onnx, subprocess
    main = os.path.join(work, "isnet-main.onnx")
    onnx.utils.extract_model(onnx_path, main, ["input_image"], ["output_image"])
    env = dict(os.environ, PATH=os.path.dirname(sys.executable) + os.pathsep + os.environ["PATH"],
               CUDA_VISIBLE_DEVICES="-1", TF_CPP_MIN_LOG_LEVEL="2")
    fixed_batch_of_one = ["-b", "1"]
    keep_input_nchw = ["-kat", "input_image"]
    subprocess.run([sys.executable, "-m", "onnx2tf", "-i", main, "-o", os.path.join(work, "onnx2tf"),
                    *fixed_batch_of_one, *keep_input_nchw], check=True, env=env)
    return os.path.join(work, "onnx2tf", "isnet-main_float32.tflite")


def read_model_with_external_buffers_inlined(path):
    from ai_edge_litert import schema_py_generated as S
    buf = open(path, "rb").read()
    m = S.ModelT.InitFromObj(S.Model.GetRootAsModel(buf, 0))
    for b in m.buffers:
        if b.size:
            b.data = np.frombuffer(buf, np.uint8, int(b.size), int(b.offset))
            b.offset = b.size = 0
    return m


def write_model(m, path):
    import flatbuffers
    b = flatbuffers.Builder(1 << 20)
    b.Finish(m.Pack(b), b"TFL3")
    open(path, "wb").write(b.Output())


def append_reshape_of_nhwc_output_to_nchw(src, dst, name="output_image"):
    from ai_edge_litert import schema_py_generated as S
    m = read_model_with_external_buffers_inlined(src)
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
    write_model(m, dst)


def static_recipe(activation_bits=8, symmetric_activations=False, weight_granularity="CHANNELWISE",
                  keep_float_ops=(), keep_float_tensors=()):
    float_model_edges = ("INPUT", "OUTPUT")
    t = lambda bits, sym, gran: {"num_bits": bits, "symmetric": sym, "granularity": gran, "dtype": "INT"}
    r = [{"regex": ".*", "operation": "*", "algorithm_key": "min_max_uniform_quantize",
          "op_config": {"activation_tensor_config": t(activation_bits, symmetric_activations, "TENSORWISE"),
                        "weight_tensor_config": t(8, True, weight_granularity), "compute_precision": "INTEGER",
                        "explicit_dequantize": False, "skip_checks": False, "min_weight_elements": 0}}]
    r += [{"regex": ".*", "operation": op, "algorithm_key": "no_quantize"} for op in (*float_model_edges, *keep_float_ops)]
    r += [{"regex": rx, "operation": "*", "algorithm_key": "no_quantize"} for rx in keep_float_tensors]
    return r


def convert(args):
    from ai_edge_quantizer import quantizer, recipe, recipe_manager, qtyping
    os.makedirs(args.out, exist_ok=True)
    os.makedirs(args.work, exist_ok=True)
    float_model = onnx_to_float_tflite_with_nchw_input_and_nhwc_output(args.onnx, args.work)

    def write(q, name, cal=None):
        tmp = os.path.join(args.work, name)
        q.quantize(cal, enable_progress_bar=False, enable_progress_report=False).export_model(tmp, overwrite=True)
        append_reshape_of_nhwc_output_to_nchw(tmp, os.path.join(args.out, name))
        print("wrote", name, os.path.getsize(os.path.join(args.out, name)), "bytes", flush=True)

    append_reshape_of_nhwc_output_to_nchw(float_model, os.path.join(args.out, "isnet-fp32.tflite"))
    fp16 = recipe_manager.RecipeManager()
    fp16.add_weight_only_config(regex=".*", operation_name=qtyping.TFLOperationName.ALL_SUPPORTED, num_bits=16,
                                algorithm_key="float_casting")
    write(quantizer.Quantizer(float_model, fp16.get_quantization_recipe()), "isnet-fp16.tflite")
    write(quantizer.Quantizer(float_model, recipe.dynamic_wi8_afp32()), "isnet-int8-dynamic.tflite")

    files = photo_files(args.photo_dir, PHOTOS["calib"])
    q = quantizer.Quantizer(float_model, static_recipe())
    cal = q.calibrate({SIGNATURE: [{"input_image": load_photo(f)} for f in files]}, num_threads=4)
    write(q, "isnet-int8.tflite", cal)
    mixed = static_recipe(keep_float_tensors=OUTPUT_HEAD_TENSORS + LAST_DECODER_STAGE_TENSORS)
    write(quantizer.Quantizer(float_model, mixed), "isnet-int8-mixed.tflite", cal)



def minmax(y):
    y = y.reshape(SIZE, SIZE).astype(np.float32)
    return (y - y.min()) / max(float(y.max() - y.min()), 1e-9)


def iou_and_mae(y, ref):
    a, b = y >= MASK_THRESHOLD, ref >= MASK_THRESHOLD
    return float((a & b).sum() / max((a | b).sum(), 1)), float(np.abs(y - ref).mean())


def onnx_masks_min_max_normalised_as_in_the_app(onnx_path, files):
    import onnxruntime as ort
    so = ort.SessionOptions()
    so.intra_op_num_threads = 4
    s = ort.InferenceSession(onnx_path, so, providers=["CPUExecutionProvider"])
    out, ts = [], []
    for f in files:
        x = load_photo(f)
        t = time.perf_counter()
        y = s.run(["output_image"], {"input_image": x})[0]
        ts.append(time.perf_counter() - t)
        out.append(minmax(y))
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
        iou, mae = iou_and_mae(minmax(it.get_tensor(o["index"])), ref)
        ious.append(iou); maes.append(mae)
    w = int(np.argmin(ious))
    return dict(file=os.path.basename(path), bytes=os.path.getsize(path), mean_iou=float(np.mean(ious)), worst_iou=ious[w],
                worst_photo=os.path.basename(files[w])[:12], mae=float(np.mean(maes)), worst_mae=max(maes),
                ms_per_run=1000 * float(np.median(ts[1:])), threads=threads)


def evaluate(args):
    files = photo_files(args.photo_dir, [e["id"] for e in PHOTOS["eval"]])
    refs, ort_t = onnx_masks_min_max_normalised_as_in_the_app(args.onnx, files)
    print(f"onnxruntime reference: {1000 * ort_t:.0f} ms per run (4 threads)")
    rows = [run_variant(p, files, refs) for p in sorted(glob.glob(os.path.join(args.out, "isnet-*.tflite")))]
    print("| file | MB | mean IoU | worst IoU (photo) | MAE | ms/run |\n|---|---|---|---|---|---|")
    for r in rows:
        print(f"| {r['file']} | {r['bytes'] / 1e6:.1f} | {r['mean_iou']:.4f} | {r['worst_iou']:.3f} ({r['worst_photo']}) | "
              f"{r['mae']:.4f} | {r['ms_per_run']:.0f} |")
    json.dump(rows, open(os.path.join(args.out, "isnet-eval.json"), "w"), indent=1)


if __name__ == "__main__":
    layout = argparse.RawDescriptionHelpFormatter
    photo_dir_help = "folder of the COCO val2017 photos that isnet_litert_photos.json lists; never commit them"
    ap = argparse.ArgumentParser(
        description="Converts IS-Net (isnet-general-use.onnx) to LiteRT (.tflite) files and measures what each loses.",
        epilog=SETUP, formatter_class=layout)
    sub = ap.add_subparsers(required=True)
    p = sub.add_parser("fetch", help="download the study photos")
    p.add_argument("photo_dir", help=photo_dir_help)
    p.set_defaults(fn=fetch)
    for name, fn, summary, details in (
            ("convert", convert, "write the .tflite files (about 10 minutes)", CONVERT_DETAILS),
            ("eval", evaluate, "compare the masks of the converted files with the ONNX model's; run convert first", None)):
        p = sub.add_parser(name, help=summary, description=details or summary, formatter_class=layout)
        p.add_argument("onnx", help=f"{ONNX_URL}, sha256 {ONNX_SHA256}")
        p.add_argument("photo_dir", help=photo_dir_help)
        p.add_argument("--out", default="target/models", help="folder of the .tflite files (default: %(default)s)")
        p.add_argument("--work", default="target/models/.work", help="scratch dir for intermediate files")
        p.set_defaults(fn=fn)
    a = ap.parse_args()
    a.fn(a)
