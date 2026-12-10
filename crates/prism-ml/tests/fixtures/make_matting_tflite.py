"""Writes `matting.tflite`: a tiny stand-in for FBA's tile files, with the same I/O names and
layout at a 64 px tile:
  input  `dist`  [1,2,64,64]  distance to the nearest sure background (0) and foreground (1)
  input  `image` [1,3,64,64]  RGB 0..1
  output `matte` [1,4,64,64]  alpha = d_bg / (d_bg + d_fg), then the image as F
The inputs are in the opposite order to FBA's files, so the app must feed them by name.

    ~/.cache/prism-ben2/venv/bin/python make_matting_tflite.py
(the venv models/export/ben2_litert.py sets up: torch, litert_torch, ai_edge_litert, flatbuffers)
"""

import flatbuffers
import litert_torch
import torch
from ai_edge_litert import schema_py_generated as S

T = 64


class Matting(torch.nn.Module):
    def forward(self, dist, image):
        alpha = dist[:, :1] / (dist[:, :1] + dist[:, 1:] + 1e-6)
        return torch.cat([alpha, image], dim=1)


litert_torch.convert(Matting().eval(), (torch.rand(1, 2, T, T), torch.rand(1, 3, T, T))).export("raw.tflite")


def name_tensors_over_the_converters_args_0_names():
    buf = bytearray(open("raw.tflite", "rb").read())
    m = S.ModelT.InitFromObj(S.Model.GetRootAsModel(buf, 0))
    g = m.subgraphs[0]
    names = {i: {2: b"dist", 3: b"image"}[int(g.tensors[i].shape[1])] for i in g.inputs}
    names[g.outputs[0]] = b"matte"
    for i, n in names.items():
        g.tensors[i].name = n
    for sig in m.signatureDefs or []:
        for t in list(sig.inputs) + list(sig.outputs):
            t.name = names[t.tensorIndex]
    b = flatbuffers.Builder(1 << 16)
    b.Finish(m.Pack(b), b"TFL3")
    open("matting.tflite", "wb").write(b.Output())


name_tensors_over_the_converters_args_0_names()
