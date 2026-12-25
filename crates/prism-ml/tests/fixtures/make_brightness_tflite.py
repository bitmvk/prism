import sys

try:
    import tensorflow as tf
except ImportError as missing:
    sys.exit(f"{missing}\nsetup: uv venv && uv pip install tensorflow-cpu==2.20.0")

LITERT_TWIN_OF_BRIGHTNESS_ONNX = "brightness.tflite"
NHWC_INPUT_SHAPE = [1, 64, 64, 3]
CHANNEL_AXIS = 3
DARKEST_BRIGHT_MEAN = 0.5
LOGITS_PER_UNIT_OF_BRIGHTNESS = 20.0


class Brightness(tf.Module):
    @tf.function(input_signature=[tf.TensorSpec(NHWC_INPUT_SHAPE, tf.float32, name="input")])
    def __call__(self, x):
        return {"output": (tf.reduce_mean(x, axis=CHANNEL_AXIS, keepdims=True) - DARKEST_BRIGHT_MEAN)
                * LOGITS_PER_UNIT_OF_BRIGHTNESS}


m = Brightness()
conv = tf.lite.TFLiteConverter.from_concrete_functions([m.__call__.get_concrete_function()], m)
open(LITERT_TWIN_OF_BRIGHTNESS_ONNX, "wb").write(conv.convert())
