import sys

try:
    import flatbuffers
    import litert_torch
    import torch
    from ai_edge_litert import schema_py_generated as S
except ImportError as missing:
    sys.exit(f"{missing}\nrun this in the venv that models/export/ben2_litert.py says how to set up")

TILE = 64
DISTANCES_TO_SURE_BACKGROUND_AND_FOREGROUND = 2
RGB = 3
INPUT_NAME_BY_CHANNELS = {DISTANCES_TO_SURE_BACKGROUND_AND_FOREGROUND: b"dist", RGB: b"image"}


class Matting(torch.nn.Module):
    def forward(self, dist, image):
        alpha = dist[:, :1] / (dist[:, :1] + dist[:, 1:] + 1e-6)
        foreground = image
        return torch.cat([alpha, foreground], dim=1)


def write_like_fba_but_with_the_inputs_swapped_so_they_must_be_fed_by_name():
    dist = torch.rand(1, DISTANCES_TO_SURE_BACKGROUND_AND_FOREGROUND, TILE, TILE)
    image = torch.rand(1, RGB, TILE, TILE)
    litert_torch.convert(Matting().eval(), (dist, image)).export("raw.tflite")
    name_tensors()


def name_tensors():
    buf = bytearray(open("raw.tflite", "rb").read())
    m = S.ModelT.InitFromObj(S.Model.GetRootAsModel(buf, 0))
    g = m.subgraphs[0]
    names = {i: INPUT_NAME_BY_CHANNELS[int(g.tensors[i].shape[1])] for i in g.inputs}
    names[g.outputs[0]] = b"matte"
    for i, n in names.items():
        g.tensors[i].name = n
    for sig in m.signatureDefs or []:
        for t in list(sig.inputs) + list(sig.outputs):
            t.name = names[t.tensorIndex]
    b = flatbuffers.Builder(1 << 16)
    b.Finish(m.Pack(b), b"TFL3")
    open("matting.tflite", "wb").write(b.Output())


write_like_fba_but_with_the_inputs_swapped_so_they_must_be_fed_by_name()
