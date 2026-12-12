package speech

import (
	"context"
	"fmt"
	"os"
	"path/filepath"
	"runtime"
	"strings"
	"sync"

	sherpa "github.com/k2-fsa/sherpa-onnx-go/sherpa_onnx"
)

func numThreads() int {
	n := runtime.NumCPU() / 2
	if n < 1 {
		n = 1
	}
	if n > 8 {
		n = 8
	}
	return n
}

func mustExist(paths ...string) error {
	for _, p := range paths {
		if _, err := os.Stat(p); err != nil {
			return fmt.Errorf("model file missing: %s", p)
		}
	}
	return nil
}

// firstExisting returns the first path that exists among candidates.
func firstExisting(dir string, names ...string) string {
	for _, n := range names {
		p := filepath.Join(dir, n)
		if _, err := os.Stat(p); err == nil {
			return p
		}
	}
	return filepath.Join(dir, names[0])
}

// SherpaTransducerSTT runs an offline NeMo transducer (Parakeet) model.
type SherpaTransducerSTT struct {
	mu   sync.Mutex
	rec  *sherpa.OfflineRecognizer
	name string
}

// NewSherpaTransducerSTT loads encoder/decoder/joiner/tokens from dir.
func NewSherpaTransducerSTT(dir, name string) (*SherpaTransducerSTT, error) {
	enc := firstExisting(dir, "encoder.int8.onnx", "encoder.onnx")
	dec := firstExisting(dir, "decoder.int8.onnx", "decoder.onnx")
	joi := firstExisting(dir, "joiner.int8.onnx", "joiner.onnx")
	tok := filepath.Join(dir, "tokens.txt")
	if err := mustExist(enc, dec, joi, tok); err != nil {
		return nil, err
	}
	cfg := sherpa.OfflineRecognizerConfig{}
	cfg.FeatConfig = sherpa.FeatureConfig{SampleRate: 16000, FeatureDim: 80}
	cfg.ModelConfig.Transducer = sherpa.OfflineTransducerModelConfig{Encoder: enc, Decoder: dec, Joiner: joi}
	cfg.ModelConfig.Tokens = tok
	cfg.ModelConfig.NumThreads = numThreads()
	cfg.ModelConfig.Provider = "cpu"
	cfg.ModelConfig.ModelType = "nemo_transducer"
	cfg.DecodingMethod = "greedy_search"
	rec := sherpa.NewOfflineRecognizer(&cfg)
	if rec == nil {
		return nil, fmt.Errorf("failed to load STT model from %s", dir)
	}
	return &SherpaTransducerSTT{rec: rec, name: name}, nil
}

func (s *SherpaTransducerSTT) Name() string { return s.name }

func (s *SherpaTransducerSTT) Transcribe(ctx context.Context, samples []float32, rate int) (string, error) {
	if err := ctx.Err(); err != nil {
		return "", err
	}
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.rec == nil {
		return "", fmt.Errorf("stt closed")
	}
	st := sherpa.NewOfflineStream(s.rec)
	defer sherpa.DeleteOfflineStream(st)
	st.AcceptWaveform(rate, samples)
	s.rec.Decode(st)
	return strings.TrimSpace(st.GetResult().Text), nil
}

func (s *SherpaTransducerSTT) Close() {
	s.mu.Lock()
	defer s.mu.Unlock()
	if s.rec != nil {
		sherpa.DeleteOfflineRecognizer(s.rec)
		s.rec = nil
	}
}

// SherpaPiperTTS runs a Piper (VITS) voice.
type SherpaPiperTTS struct {
	mu   sync.Mutex
	tts  *sherpa.OfflineTts
	name string
	sid  int
}

// NewSherpaPiperTTS loads <voice>.onnx, tokens.txt and espeak-ng-data from dir.
func NewSherpaPiperTTS(dir, name string, speaker int) (*SherpaPiperTTS, error) {
	matches, _ := filepath.Glob(filepath.Join(dir, "*.onnx"))
	if len(matches) == 0 {
		return nil, fmt.Errorf("no .onnx voice in %s", dir)
	}
	tok := filepath.Join(dir, "tokens.txt")
	data := filepath.Join(dir, "espeak-ng-data")
	if err := mustExist(tok, data); err != nil {
		return nil, err
	}
	cfg := sherpa.OfflineTtsConfig{}
	cfg.Model.Vits = sherpa.OfflineTtsVitsModelConfig{
		Model: matches[0], Tokens: tok, DataDir: data,
		NoiseScale: 0.667, NoiseScaleW: 0.8, LengthScale: 1.0,
	}
	cfg.Model.NumThreads = numThreads()
	cfg.Model.Provider = "cpu"
	cfg.MaxNumSentences = 1
	t := sherpa.NewOfflineTts(&cfg)
	if t == nil {
		return nil, fmt.Errorf("failed to load TTS voice from %s", dir)
	}
	if speaker < 0 || speaker >= t.NumSpeakers() {
		speaker = 0
	}
	return &SherpaPiperTTS{tts: t, name: name, sid: speaker}, nil
}

func (t *SherpaPiperTTS) Name() string { return t.name }

func (t *SherpaPiperTTS) Synthesize(ctx context.Context, text string, speed float32) ([]float32, int, error) {
	if err := ctx.Err(); err != nil {
		return nil, 0, err
	}
	if speed <= 0 {
		speed = 1
	}
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.tts == nil {
		return nil, 0, fmt.Errorf("tts closed")
	}
	a := t.tts.Generate(text, t.sid, speed)
	if a == nil {
		return nil, 0, fmt.Errorf("tts generation failed")
	}
	return a.Samples, a.SampleRate, nil
}

func (t *SherpaPiperTTS) Close() {
	t.mu.Lock()
	defer t.mu.Unlock()
	if t.tts != nil {
		sherpa.DeleteOfflineTts(t.tts)
		t.tts = nil
	}
}

// SileroFactory creates Silero VADs from one model file.
type SileroFactory struct {
	Model string
}

func (f *SileroFactory) NewVAD(minSilenceMs int) (VAD, error) {
	if err := mustExist(f.Model); err != nil {
		return nil, err
	}
	if minSilenceMs <= 0 {
		minSilenceMs = 700
	}
	cfg := sherpa.VadModelConfig{
		SileroVad: sherpa.SileroVadModelConfig{
			Model:              f.Model,
			Threshold:          vadThreshold,
			MinSilenceDuration: float32(minSilenceMs) / 1000,
			MinSpeechDuration:  0.25,
			WindowSize:         512,
			MaxSpeechDuration:  30,
		},
		SampleRate: 16000,
		NumThreads: 1,
		Provider:   "cpu",
	}
	v := sherpa.NewVoiceActivityDetector(&cfg, 60)
	if v == nil {
		return nil, fmt.Errorf("failed to load VAD")
	}
	return &sileroVAD{v: v, cfg: cfg}, nil
}

type sileroVAD struct {
	v        *sherpa.VoiceActivityDetector
	cfg      sherpa.VadModelConfig
	pending  []float32
	speaking bool
	// history keeps recent audio so segments can get a pre-roll (the detector
	// reacts a bit late and would otherwise clip the first word).
	history []float32
	histOff int // absolute sample index of history[0]
	fed     int // absolute samples fed so far
	base    int // absolute sample index where the detector was last reset
}

const (
	vadThreshold = 0.5
	preRoll      = 16000 * 500 / 1000 // 500 ms
	maxHistory   = 16000 * 40         // 40 s
)

func (s *sileroVAD) Feed(samples []float32) []VADEvent {
	var evs []VADEvent
	s.pending = append(s.pending, samples...)
	const win = 512
	for len(s.pending) >= win {
		s.v.AcceptWaveform(s.pending[:win])
		s.history = append(s.history, s.pending[:win]...)
		s.fed += win
		if over := len(s.history) - maxHistory; over > 0 {
			s.history = s.history[over:]
			s.histOff += over
		}
		s.pending = s.pending[win:]
		if sp := s.v.IsSpeech(); sp && !s.speaking {
			s.speaking = true
			evs = append(evs, VADEvent{Kind: SpeechStart})
		}
		ended := false
		for !s.v.IsEmpty() {
			seg := s.v.Front()
			s.v.Pop()
			samples := s.withPreRoll(s.base+seg.Start, seg.Samples)
			evs = append(evs, VADEvent{Kind: SpeechEnd, Samples: samples})
			s.speaking = false
			ended = true
		}
		if ended && !s.v.IsSpeech() {
			// Silero carries state across utterances; after a finished segment that
			// state makes it react late (or not at all) to the next first word.
			// Start every utterance from a fresh detector. history keeps the audio
			// for the pre-roll, base keeps segment offsets absolute.
			s.renew()
			s.base = s.fed
		}
		if !s.v.IsSpeech() {
			s.speaking = false
		}
	}
	return evs
}

// withPreRoll returns the segment with up to preRoll samples of audio before it.
func (s *sileroVAD) withPreRoll(start int, seg []float32) []float32 {
	from := start - preRoll
	if from < s.histOff {
		from = s.histOff
	}
	if start < s.histOff || start > s.fed {
		out := make([]float32, len(seg))
		copy(out, seg)
		return out
	}
	pre := s.history[from-s.histOff : start-s.histOff]
	out := make([]float32, 0, len(pre)+len(seg))
	out = append(out, pre...)
	return append(out, seg...)
}

func (s *sileroVAD) Reset() {
	s.v.Reset()
	s.pending = nil
	s.speaking = false
	s.history = nil
	s.histOff = 0
	s.fed = 0
	s.base = 0
}

// renew replaces the detector with a fresh one (Reset alone keeps some state).
func (s *sileroVAD) renew() {
	if nv := sherpa.NewVoiceActivityDetector(&s.cfg, 60); nv != nil {
		sherpa.DeleteVoiceActivityDetector(s.v)
		s.v = nv
	} else {
		s.v.Reset()
	}
}

func (s *sileroVAD) Close() {
	if s.v != nil {
		sherpa.DeleteVoiceActivityDetector(s.v)
		s.v = nil
	}
}
