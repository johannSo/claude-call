// Schlanke C-Schnittstelle zu WebRTC Audio Processing 1.x (Systempaket
// webrtc-audio-processing-1). Nur mono, 10-ms-Blöcke, float in [-1, 1].
// Keine C++-Ausnahme darf die C-Grenze überqueren: Jede Funktion ist noexcept
// und fängt alles ab.

#include <cstddef>
#include <new>

#include "api/scoped_refptr.h"
#include "modules/audio_processing/include/audio_processing.h"

namespace {
constexpr int kShimError = -1;
}  // namespace

struct CcApm {
  rtc::scoped_refptr<webrtc::AudioProcessing> apm;
  webrtc::StreamConfig stream;
};

extern "C" {

CcApm* cc_apm_create(int rate) noexcept {
  try {
    // Sofort in den scoped_refptr, damit die Instanz auch dann freigegeben
    // wird, wenn das folgende `new` scheitert.
    rtc::scoped_refptr<webrtc::AudioProcessing> apm(
        webrtc::AudioProcessingBuilder().Create());
    if (!apm) {
      return nullptr;
    }
    return new CcApm{apm, webrtc::StreamConfig(rate, 1)};
  } catch (...) {
    return nullptr;
  }
}

void cc_apm_destroy(CcApm* h) noexcept {
  try {
    delete h;
  } catch (...) {
  }
}

// ns_level: 0 = niedrig, 1 = mittel, 2 = hoch, 3 = sehr hoch.
int cc_apm_apply_config(CcApm* h, bool echo, bool noise, int ns_level,
                        bool gain, bool high_pass) noexcept {
  if (h == nullptr || ns_level < 0 || ns_level > 3) {
    return kShimError;
  }
  try {
    using Config = webrtc::AudioProcessing::Config;
    Config config;
    config.echo_canceller.enabled = echo;
    config.echo_canceller.mobile_mode = false;
    config.noise_suppression.enabled = noise;
    config.noise_suppression.level =
        static_cast<Config::NoiseSuppression::Level>(ns_level);
    // Automatische Lautstärkeregelung rein digital mit AGC2 (adaptiv): Es gibt
    // keine Kopplung an den analogen Mikrofonpegel. AGC1 bleibt aus; dessen
    // standardmäßig aktiver analoger Regler (AgcManagerDirect) bräuchte diese
    // Kopplung.
    config.gain_controller1.enabled = false;
    config.gain_controller1.analog_gain_controller.enabled = false;
    config.gain_controller2.enabled = gain;
    config.gain_controller2.adaptive_digital.enabled = gain;
    config.high_pass_filter.enabled = high_pass;
    h->apm->ApplyConfig(config);
    return 0;
  } catch (...) {
    return kShimError;
  }
}

// Mikrofon, an Ort und Stelle. `frames` muss 10 ms bei der Rate sein.
int cc_apm_process_stream(CcApm* h, float* data, size_t frames) noexcept {
  if (h == nullptr || data == nullptr || frames != h->stream.num_frames()) {
    return kShimError;
  }
  try {
    float* channels[1] = {data};
    return h->apm->ProcessStream(channels, h->stream, h->stream, channels);
  } catch (...) {
    return kShimError;
  }
}

// Referenzsignal (Lautsprecher), an Ort und Stelle.
int cc_apm_process_reverse_stream(CcApm* h, float* data,
                                  size_t frames) noexcept {
  if (h == nullptr || data == nullptr || frames != h->stream.num_frames()) {
    return kShimError;
  }
  try {
    float* channels[1] = {data};
    return h->apm->ProcessReverseStream(channels, h->stream, h->stream,
                                        channels);
  } catch (...) {
    return kShimError;
  }
}

int cc_apm_set_stream_delay_ms(CcApm* h, int ms) noexcept {
  if (h == nullptr) {
    return kShimError;
  }
  try {
    return h->apm->set_stream_delay_ms(ms);
  } catch (...) {
    return kShimError;
  }
}

}  // extern "C"
