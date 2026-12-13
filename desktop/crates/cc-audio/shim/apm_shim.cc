// Schlanke C-Schnittstelle zu WebRTC Audio Processing 1.x (Systempaket
// webrtc-audio-processing-1). Nur mono, 10-ms-Blöcke, float in [-1, 1].

#include <cstddef>
#include <new>

#include "api/scoped_refptr.h"
#include "modules/audio_processing/include/audio_processing.h"

struct CcApm {
  rtc::scoped_refptr<webrtc::AudioProcessing> apm;
  webrtc::StreamConfig stream;
};

extern "C" {

CcApm* cc_apm_create(int rate) {
  try {
    webrtc::AudioProcessing* raw = webrtc::AudioProcessingBuilder().Create();
    if (raw == nullptr) {
      return nullptr;
    }
    CcApm* h = new CcApm{rtc::scoped_refptr<webrtc::AudioProcessing>(raw),
                         webrtc::StreamConfig(rate, 1)};
    return h;
  } catch (...) {
    return nullptr;
  }
}

void cc_apm_destroy(CcApm* h) { delete h; }

// ns_level: 0 = niedrig, 1 = mittel, 2 = hoch, 3 = sehr hoch.
int cc_apm_apply_config(CcApm* h, bool echo, bool noise, int ns_level,
                        bool gain, bool high_pass) {
  if (h == nullptr || ns_level < 0 || ns_level > 3) {
    return -1;
  }
  try {
    webrtc::AudioProcessing::Config config;
    config.echo_canceller.enabled = echo;
    config.echo_canceller.mobile_mode = false;
    config.noise_suppression.enabled = noise;
    config.noise_suppression.level =
        static_cast<webrtc::AudioProcessing::Config::NoiseSuppression::Level>(
            ns_level);
    config.gain_controller1.enabled = gain;
    config.gain_controller1.mode =
        webrtc::AudioProcessing::Config::GainController1::kAdaptiveDigital;
    config.high_pass_filter.enabled = high_pass;
    h->apm->ApplyConfig(config);
    return 0;
  } catch (...) {
    return -1;
  }
}

// Mikrofon, an Ort und Stelle. `frames` muss 10 ms bei der Rate sein.
int cc_apm_process_stream(CcApm* h, float* data, size_t frames) {
  if (h == nullptr || data == nullptr || frames != h->stream.num_frames()) {
    return -1;
  }
  float* channels[1] = {data};
  return h->apm->ProcessStream(channels, h->stream, h->stream, channels);
}

// Referenzsignal (Lautsprecher), an Ort und Stelle.
int cc_apm_process_reverse_stream(CcApm* h, float* data, size_t frames) {
  if (h == nullptr || data == nullptr || frames != h->stream.num_frames()) {
    return -1;
  }
  float* channels[1] = {data};
  return h->apm->ProcessReverseStream(channels, h->stream, h->stream,
                                      channels);
}

int cc_apm_set_stream_delay_ms(CcApm* h, int ms) {
  if (h == nullptr) {
    return -1;
  }
  return h->apm->set_stream_delay_ms(ms);
}

}  // extern "C"
