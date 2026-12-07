"""Lists the ops of a .tflite file that LiteRT's GPU delegate will not take, so they run on the CPU.

A static approximation of the delegate's own checks: the op must be one the delegate parses
(tflite/delegates/gpu/common/model_builder.cc, LiteRT main, read 2026-12-07:
https://github.com/google-ai-edge/LiteRT/blob/main/tflite/delegates/gpu/common/model_builder.cc), its tensors must have
at most 4 dimensions, and GATHER needs 1-D indices (tflite/tools/versioning/gpu_compatibility.cc). The delegate has
more per-op rules (broadcasts, constant operands, op versions), so a device run is the real test: Settings' AI masks
performance test reports whether every op ran on the GPU. TensorFlow's `Analyzer(gpu_compatibility=True)` is no help
here: in 2.22 it passes TOPK_V2 and CUMSUM models too. RELU_0_TO_1 is parsed on main but not by the GPU delegate
in ai-edge-litert 2.3.0 ("Not supported op RELU_0_TO_1"), so it is left out.

Usage: python models/export/litert_gpu_ops.py model.tflite
"""
import collections, sys
from ai_edge_litert import schema_py_generated as S

GPU_OPS = set("""ABS ADD ADD_N AVERAGE_POOL_2D BATCH_MATMUL CAST CONCATENATION CONV_2D COS CUMSUM DENSIFY DEPTHWISE_CONV_2D
DEPTH_TO_SPACE DEQUANTIZE DIV EQUAL ELU EXP FLOOR FLOOR_DIV FLOOR_MOD FULLY_CONNECTED GATHER GELU GREATER GREATER_EQUAL
HARD_SWISH LESS LESS_EQUAL LOGISTIC LOG LOGICAL_AND LSTM MAXIMUM MAX_POOL_2D MEAN MINIMUM MIRROR_PAD MUL NEG NOT_EQUAL
ONE_HOT PACK PAD PADV2 POW REDUCE_MAX REDUCE_MIN REDUCE_PROD QUANTIZE RELU RELU6 RELU_N1_TO_1 LEAKY_RELU
PRELU RESHAPE RESIZE_BILINEAR RESIZE_NEAREST_NEIGHBOR RSQRT SELECT SELECT_V2 SIGN SIN SLICE SOFTMAX SPACE_TO_DEPTH SPLIT
SPLIT_V SQRT SQUARE SQUARED_DIFFERENCE STRIDED_SLICE SUB SUM TANH TILE TRANSPOSE TRANSPOSE_CONV UNPACK""".split())


def cpu_ops(path):
    """Counter of (op, reason) for the ops the GPU delegate would leave to the CPU, and the total op count."""
    m = S.Model.GetRootAsModel(open(path, "rb").read(), 0)
    names = {v: k for k, v in S.BuiltinOperator.__dict__.items() if not k.startswith("_")}
    g = m.Subgraphs(0)
    out = collections.Counter()
    for i in range(g.OperatorsLength()):
        op = g.Operators(i)
        oc = m.OperatorCodes(op.OpcodeIndex())
        name = names[max(oc.BuiltinCode(), oc.DeprecatedBuiltinCode())]
        tensors = [op.Inputs(j) for j in range(op.InputsLength()) if op.Inputs(j) >= 0]
        tensors += [op.Outputs(j) for j in range(op.OutputsLength())]
        if name not in GPU_OPS:
            out[(name, "not a GPU op")] += 1
        elif any(g.Tensors(t).ShapeLength() > 4 for t in tensors):
            out[(name, "over 4 dimensions")] += 1
        elif name == "GATHER" and g.Tensors(op.Inputs(1)).ShapeLength() != 1:
            out[(name, "indices not 1-D")] += 1
    return out, g.OperatorsLength()


if __name__ == "__main__":
    for p in sys.argv[1:]:
        bad, total = cpu_ops(p)
        print(f"{p}: {sum(bad.values())} of {total} ops left to the CPU")
        for (name, why), n in bad.most_common():
            print(f"  {n} {name} ({why})")
