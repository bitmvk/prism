"""Writes `matting-image.tflite`: a tiny stand-in for MODNet's tile file, a matting file that
reads the photo only (no distance maps), at a 64 px tile:
  input  `image` [1,3,64,64]  RGB
  output `matte` [1,1,64,64]  alpha = the mean of the three channels

    python make_matting_image_tflite.py
(in a venv with torch, litert_torch, ai_edge_litert and flatbuffers)
"""

import flatbuffers
import litert_torch
import torch
from ai_edge_litert import schema_py_generated as S

T = 64


class Matting(torch.nn.Module):
    def forward(self, image):
        return image.mean(dim=1, keepdim=True)


litert_torch.convert(Matting().eval(), (torch.rand(1, 3, T, T),)).export("raw.tflite")


def name_tensors_over_the_converters_args_0_names():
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


name_tensors_over_the_converters_args_0_names()
