#include <jxl/encode.h>
#include <jxl/thread_parallel_runner.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

typedef struct {
  uint32_t width;
  uint32_t height;
  uint32_t channels;
  uint32_t bits;
  int32_t lossless;
  float quality;
  int32_t effort;
  int32_t primaries;
  int32_t transfer;
  double encoding_gamma;
  float brightest_nits_or_0_for_sdr;
  const uint8_t *icc;
  size_t icc_len;
  const uint8_t *exif_box;
  size_t exif_box_len;
} PrismJxlParams;

enum { INITIAL_OUTPUT_CAPACITY = 1 << 20 };

static int fail(char *err, size_t err_len, const char *what, JxlEncoder *enc) {
  snprintf(err, err_len, "%s (libjxl error %d)", what, enc ? (int)JxlEncoderGetError(enc) : 0);
  return 0;
}

void prism_jxl_free(uint8_t *out) { free(out); }

void *prism_jxl_runner_create(void) {
  return JxlThreadParallelRunnerCreate(NULL, JxlThreadParallelRunnerDefaultNumWorkerThreads());
}

int prism_jxl_encode(const PrismJxlParams *p, void *runner, const void *pixels, size_t pixels_len,
                     uint8_t **out, size_t *out_len, char *err, size_t err_len) {
  int ok = 0;
  uint8_t *buf = NULL;
  JxlEncoder *enc = JxlEncoderCreate(NULL);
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
  if (p->exif_box_len > 0 && JxlEncoderUseBoxes(enc) != JXL_ENC_SUCCESS) {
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
  info.intensity_target = p->brightest_nits_or_0_for_sdr;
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
    c.gamma = p->encoding_gamma;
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

  if (p->exif_box_len > 0) {
    if (JxlEncoderAddBox(enc, "Exif", p->exif_box, p->exif_box_len, JXL_FALSE) != JXL_ENC_SUCCESS) {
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

  size_t cap = INITIAL_OUTPUT_CAPACITY, size = 0;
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
  if (enc) JxlEncoderDestroy(enc);
  return ok;
}
