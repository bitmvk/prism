import sys

try:
    import flatbuffers
    import litert_torch
    import torch
    from ai_edge_litert import schema_py_generated as S
except ImportError as missing:
    sys.exit(f"{missing}\nrun this in the venv that models/export/ben2_litert.py says how to set up")

TILE = 64
RGB = 3


class Matting(torch.nn.Module):
    def forward(self, image):
        return image.mean(dim=1, keepdim=True)


def write_like_modnet_which_reads_the_photo_only():
    litert_torch.convert(Matting().eval(), (torch.rand(1, RGB, TILE, TILE),)).export("raw.tflite")
    name_tensors()


def name_tensors():
    buf = bytearray(open("raw.tflite", "rb").read())
    m = S.ModelT.InitFromObj(S.Model.GetRootAsModel(buf, 0))
    g = m.subgraphs[0]
    names = {g.inputs[0]: b"image", g.outputs[0]: b"matte"}
    for i, n in names.items():
        g.tensors[i].name = n
    for sig in m.signatureDefs or []:
        for t in list(sig.inputs) + list(sig.outputs):
            t.name = names[t.tensorIndex]
    b = flatbuffers.Builder(1 << 16)
    b.Finish(m.Pack(b), b"TFL3")
    open("matting-image.tflite", "wb").write(b.Output())


write_like_modnet_which_reads_the_photo_only()
