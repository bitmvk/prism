/* Prism's encode shim over libjxl: one flat call (src/lib.rs mirrors PrismJxlParams), so no
 * libjxl struct layout has to be repeated in Rust. Encodes one frame, optionally with an Exif
 * box, into a malloc'ed buffer the caller frees with prism_jxl_free. */
#include <jxl/encode.h>
#include <jxl/thread_parallel_runner.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
  uint32_t width;
  uint32_t height;
  /* 3 (RGB) or 4 (RGBA), interleaved. */
  uint32_t channels;
  /* 8 (uint8 samples) or 16 (native-endian uint16 samples). */
  uint32_t bits;
  /* Non-zero: mathematically lossless; else lossy at `quality`. */
  int32_t lossless;
  /* 0..100, as libjxl's JxlEncoderDistanceFromQuality. */
  float quality;
  /* libjxl effort, 1..10. */
  int32_t effort;
  /* An enum colour encoding (JxlPrimaries / JxlTransferFunction, D65 white), used when
   * icc_len is 0. transfer 65535 is a pure gamma: encoded = linear^gamma. */
  int32_t primaries;
  int32_t transfer;
  double gamma;
  const uint8_t *icc;
  size_t icc_len;
  /* An Exif box's contents (4-byte offset, then the TIFF block), or none. */
  const uint8_t *exif;
  size_t exif_len;
} PrismJxlParams;

static int fail(char *err, size_t err_len, const char *what, JxlEncoder *enc) {
  snprintf(err, err_len, "%s (libjxl error %d)", what, enc ? (int)JxlEncoderGetError(enc) : 0);
  return 0;
}

void prism_jxl_free(uint8_t *out) { free(out); }

/* Returns 1 with *out / *out_len set, or 0 with a message in err. */
int prism_jxl_encode(const PrismJxlParams *p, const void *pixels, size_t pixels_len,
                     uint8_t **out, size_t *out_len, char *err, size_t err_len) {
  int ok = 0;
  uint8_t *buf = NULL;
  JxlEncoder *enc = JxlEncoderCreate(NULL);
  void *runner = JxlThreadParallelRunnerCreate(NULL, JxlThreadParallelRunnerDefaultNumWorkerThreads());
  *out = NULL;
  *out_len = 0;
  if (!enc || !runner) {
    ok = fail(err, err_len, "out of memory", NULL);
    goto done;
  }
  if (JxlEncoderSetParallelRunner(enc, JxlThreadParallelRunner, runner) != JXL_ENC_SUCCESS) {
    ok = fail(err, err_len, "threads", enc);
    goto done;
  }
  if (p->exif_len > 0 && JxlEncoderUseBoxes(enc) != JXL_ENC_SUCCESS) {
    ok = fail(err, err_len, "boxes", enc);
    goto done;
  }

  JxlBasicInfo info;
  JxlEncoderInitBasicInfo(&info);
  info.xsize = p->width;
  info.ysize = p->height;
  info.bits_per_sample = p->bits;
  info.exponent_bits_per_sample = 0;
  info.num_color_channels = 3;
  info.num_extra_channels = p->channels == 4 ? 1 : 0;
  info.alpha_bits = p->channels == 4 ? p->bits : 0;
  info.uses_original_profile = p->lossless ? JXL_TRUE : JXL_FALSE;
  if (JxlEncoderSetBasicInfo(enc, &info) != JXL_ENC_SUCCESS) {
    ok = fail(err, err_len, "basic info", enc);
    goto done;
  }

  if (p->icc_len > 0) {
    if (JxlEncoderSetICCProfile(enc, p->icc, p->icc_len) != JXL_ENC_SUCCESS) {
      ok = fail(err, err_len, "ICC profile", enc);
      goto done;
    }
  } else {
    JxlColorEncoding c;
    memset(&c, 0, sizeof c);
    c.color_space = JXL_COLOR_SPACE_RGB;
    c.white_point = JXL_WHITE_POINT_D65;
    c.primaries = (JxlPrimaries)p->primaries;
    c.transfer_function = (JxlTransferFunction)p->transfer;
    c.gamma = p->gamma;
    c.rendering_intent = JXL_RENDERING_INTENT_RELATIVE;
    if (JxlEncoderSetColorEncoding(enc, &c) != JXL_ENC_SUCCESS) {
      ok = fail(err, err_len, "colour encoding", enc);
      goto done;
    }
  }

  JxlEncoderFrameSettings *settings = JxlEncoderFrameSettingsCreate(enc, NULL);
  if (!settings ||
      JxlEncoderFrameSettingsSetOption(settings, JXL_ENC_FRAME_SETTING_EFFORT, p->effort) !=
          JXL_ENC_SUCCESS) {
    ok = fail(err, err_len, "frame settings", enc);
    goto done;
  }
  JxlEncoderStatus q = p->lossless
                           ? JxlEncoderSetFrameLossless(settings, JXL_TRUE)
                           : JxlEncoderSetFrameDistance(settings,
                                                        JxlEncoderDistanceFromQuality(p->quality));
  if (q != JXL_ENC_SUCCESS) {
    ok = fail(err, err_len, "quality", enc);
    goto done;
  }

  if (p->exif_len > 0) {
    if (JxlEncoderAddBox(enc, "Exif", p->exif, p->exif_len, JXL_FALSE) != JXL_ENC_SUCCESS) {
      ok = fail(err, err_len, "Exif box", enc);
      goto done;
    }
    JxlEncoderCloseBoxes(enc);
  }

  JxlPixelFormat fmt = {p->channels, p->bits == 16 ? JXL_TYPE_UINT16 : JXL_TYPE_UINT8,
                        JXL_NATIVE_ENDIAN, 0};
  if (JxlEncoderAddImageFrame(settings, &fmt, pixels, pixels_len) != JXL_ENC_SUCCESS) {
    ok = fail(err, err_len, "image", enc);
    goto done;
  }
  JxlEncoderCloseInput(enc);

  size_t cap = 1 << 20, size = 0;
  buf = malloc(cap);
  for (;;) {
    if (!buf) {
      ok = fail(err, err_len, "out of memory", NULL);
      goto done;
    }
    uint8_t *next = buf + size;
    size_t avail = cap - size;
    JxlEncoderStatus st = JxlEncoderProcessOutput(enc, &next, &avail);
    size = (size_t)(next - buf);
    if (st == JXL_ENC_SUCCESS) break;
    if (st != JXL_ENC_NEED_MORE_OUTPUT) {
      ok = fail(err, err_len, "encode", enc);
      goto done;
    }
    cap *= 2;
    uint8_t *grown = realloc(buf, cap);
    if (!grown) free(buf);
    buf = grown;
  }
  *out = buf;
  *out_len = size;
  buf = NULL;
  ok = 1;

done:
  free(buf);
  if (runner) JxlThreadParallelRunnerDestroy(runner);
  if (enc) JxlEncoderDestroy(enc);
  return ok;
}
