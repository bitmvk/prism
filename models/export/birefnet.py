"""Exports BiRefNet_lite (swin_v1_t) to ONNX with the native DeformConv op (opset 19),
returning only the final logit map. Usage: export_birefnet.py <repo> <weights.pth> <out.onnx> <size>"""
import sys, torch
repo, weights, out, size = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4])
sys.path.insert(0, repo)
import os; os.chdir(repo)
from torch.onnx import register_custom_op_symbolic
from torch.onnx import symbolic_helper as sh

@sh.parse_args("v", "v", "v", "v", "v", "i", "i", "i", "i", "i", "i", "i", "i", "b")
def deform_conv2d(g, inp, weight, offset, mask, bias, sh_, sw, ph, pw, dh, dw, n_wg, n_og, use_mask):
    kh, kw = sh._get_tensor_sizes(weight)[2:]
    args = [inp, weight, offset, bias]
    if use_mask:
        args.append(mask)
    return g.op("DeformConv", *args, dilations_i=[dh, dw], group_i=n_wg, kernel_shape_i=[kh, kw],
                offset_group_i=n_og, pads_i=[ph, pw, ph, pw], strides_i=[sh_, sw])

register_custom_op_symbolic("torchvision::deform_conv2d", deform_conv2d, 19)

from utils import check_state_dict
from models.birefnet import BiRefNet
net = BiRefNet(bb_pretrained=False)
sd = check_state_dict(torch.load(weights, map_location="cpu", weights_only=True))
net.load_state_dict(sd)
net.eval()

class Final(torch.nn.Module):
    def __init__(self, m):
        super().__init__(); self.m = m
    def forward(self, x):
        return self.m(x)[-1]

x = torch.randn(1, 3, size, size)
with torch.no_grad():
    torch.onnx.export(Final(net), x, out, opset_version=19, input_names=["input_image"],
                      output_names=["output_image"], dynamo=False)
print("exported", out)
