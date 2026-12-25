import argparse, collections
from ai_edge_litert import schema_py_generated as S

DESCRIPTION = "Lists the ops of .tflite files that LiteRT's GPU delegate will not take, so they run on the CPU."
EPILOG = """\
This approximates the delegate's own checks without running it: whether it parses the op, read on 2026-12-07 from
https://github.com/google-ai-edge/LiteRT/blob/main/tflite/delegates/gpu/common/model_builder.cc, and the tensor
dimensions it takes, with the GATHER rule from tflite/tools/versioning/gpu_compatibility.cc.
The delegate has more rules per op (broadcasts, constant operands, op versions), so a device run is the real test:
the AI masks performance test in Prism's Settings reports whether every op ran on the GPU.
TensorFlow's Analyzer(gpu_compatibility=True) is no help: in 2.22 it passes TOPK_V2 and CUMSUM models too."""

MAX_TENSOR_DIMENSIONS = 4
GATHER_INDICES_DIMENSIONS = 1
OPS_THE_DELEGATE_PARSES = set("""ABS ADD ADD_N AVERAGE_POOL_2D BATCH_MATMUL CAST CONCATENATION CONV_2D COS CUMSUM DENSIFY DEPTHWISE_CONV_2D
DEPTH_TO_SPACE DEQUANTIZE DIV EQUAL ELU EXP FLOOR FLOOR_DIV FLOOR_MOD FULLY_CONNECTED GATHER GELU GREATER GREATER_EQUAL
HARD_SWISH LESS LESS_EQUAL LOGISTIC LOG LOGICAL_AND LSTM MAXIMUM MAX_POOL_2D MEAN MINIMUM MIRROR_PAD MUL NEG NOT_EQUAL
ONE_HOT PACK PAD PADV2 POW REDUCE_MAX REDUCE_MIN REDUCE_PROD QUANTIZE RELU RELU6 RELU_0_TO_1 RELU_N1_TO_1 LEAKY_RELU
PRELU RESHAPE RESIZE_BILINEAR RESIZE_NEAREST_NEIGHBOR RSQRT SELECT SELECT_V2 SIGN SIN SLICE SOFTMAX SPACE_TO_DEPTH SPLIT
SPLIT_V SQRT SQUARE SQUARED_DIFFERENCE STRIDED_SLICE SUB SUM TANH TILE TRANSPOSE TRANSPOSE_CONV UNPACK""".split())


def cpu_op_counts_by_name_and_reason_and_total_op_count(path):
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
        if name not in OPS_THE_DELEGATE_PARSES:
            out[(name, "not a GPU op")] += 1
        elif any(g.Tensors(t).ShapeLength() > MAX_TENSOR_DIMENSIONS for t in tensors):
            out[(name, f"over {MAX_TENSOR_DIMENSIONS} dimensions")] += 1
        elif name == "GATHER" and g.Tensors(op.Inputs(1)).ShapeLength() != GATHER_INDICES_DIMENSIONS:
            out[(name, f"indices not {GATHER_INDICES_DIMENSIONS}-D")] += 1
    return out, g.OperatorsLength()


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description=DESCRIPTION, epilog=EPILOG,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("models", nargs="+", metavar="model.tflite")
    for p in ap.parse_args().models:
        bad, total = cpu_op_counts_by_name_and_reason_and_total_op_count(p)
        print(f"{p}: {sum(bad.values())} of {total} ops left to the CPU")
        for (name, why), n in bad.most_common():
            print(f"  {n} {name} ({why})")
