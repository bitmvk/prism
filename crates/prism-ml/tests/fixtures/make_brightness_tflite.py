"""Writes `brightness.tflite`, the LiteRT twin of `brightness.onnx`: logits that are positive
where the photo is bright, (mean(rgb) - 0.5) * 20, for a fixed 1x64x64x3 (NHWC) input.

    uv venv && uv pip install tensorflow-cpu==2.20.0 && python make_brightness_tflite.py
"""

import tensorflow as tf


class Brightness(tf.Module):
    @tf.function(input_signature=[tf.TensorSpec([1, 64, 64, 3], tf.float32, name="input")])
    def __call__(self, x):
        return {"output": (tf.reduce_mean(x, axis=3, keepdims=True) - 0.5) * 20.0}


m = Brightness()
conv = tf.lite.TFLiteConverter.from_concrete_functions([m.__call__.get_concrete_function()], m)
open("brightness.tflite", "wb").write(conv.convert())
