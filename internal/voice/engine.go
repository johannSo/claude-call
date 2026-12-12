// Package voice owns the active STT/TTS/VAD instances and rebuilds them when settings or models change.
package voice

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"path/filepath"
	"sync"

	"github.com/johannSo/claude-call/internal/config"
	"github.com/johannSo/claude-call/internal/models"
	"github.com/johannSo/claude-call/internal/speech"
)

var ErrNotReady = errors.New("Sprachmodelle sind noch nicht bereit")

type Engine struct {
	models   *models.Manager
	settings *config.SettingsStore
	log      *slog.Logger

	mu       sync.RWMutex
	stt      speech.STT
	tts      speech.TTS
	sttErr   error
	ttsErr   error
	sttKey   string
	ttsKey   string
	speed    float32
	vadModel string
}

func NewEngine(m *models.Manager, s *config.SettingsStore, log *slog.Logger) *Engine {
	e := &Engine{models: m, settings: s, log: log}
	s.OnChange(func(_, _ config.Settings) { e.Reload() })
	return e
}

// Status describes what is loaded, for the frontend.
type Status struct {
	STT      string `json:"stt"`
	STTError string `json:"stt_error,omitempty"`
	TTS      string `json:"tts"`
	TTSError string `json:"tts_error,omitempty"`
	VAD      bool   `json:"vad"`
}

func (e *Engine) Status() Status {
	e.mu.RLock()
	defer e.mu.RUnlock()
	st := Status{VAD: e.models.Installed("silero-vad")}
	if e.stt != nil {
		st.STT = e.stt.Name()
	}
	if e.tts != nil {
		st.TTS = e.tts.Name()
	}
	if e.sttErr != nil {
		st.STTError = e.sttErr.Error()
	}
	if e.ttsErr != nil {
		st.TTSError = e.ttsErr.Error()
	}
	return st
}

func sttKey(s config.STTSettings) string {
	if s.Backend == "openai" {
		return fmt.Sprintf("openai|%+v", s.OpenAI)
	}
	return "sherpa|" + s.Model
}

func ttsKey(s config.TTSSettings) string {
	if s.Backend == "openai" {
		return fmt.Sprintf("openai|%+v", s.OpenAI)
	}
	return fmt.Sprintf("sherpa|%s|%d", s.Voice, s.Speaker)
}

// Reload (re)creates STT/TTS if their configuration changed or they failed before.
func (e *Engine) Reload() {
	s := e.settings.Get()
	e.mu.Lock()
	defer e.mu.Unlock()
	e.speed = s.TTS.Speed
	e.vadModel = filepath.Join(e.models.Path("silero-vad"), "silero_vad.onnx")

	if k := sttKey(s.STT); k != e.sttKey || e.stt == nil {
		var n speech.STT
		var err error
		if s.STT.Backend == "openai" {
			n = &speech.OpenAISTT{Cfg: s.STT.OpenAI}
		} else if md, ok := models.Find(s.STT.Model); !ok || md.Kind != models.KindSTT {
			err = fmt.Errorf("unbekanntes STT-Modell %q", s.STT.Model)
		} else if !e.models.Installed(md.ID) {
			err = fmt.Errorf("STT-Modell %s ist nicht installiert", md.Name)
		} else {
			n, err = speech.NewSherpaTransducerSTT(e.models.Path(md.ID), md.Name)
		}
		if err == nil {
			if e.stt != nil {
				old := e.stt
				go old.Close() // calls in flight hold their own lock
			}
			e.stt, e.sttKey, e.sttErr = n, k, nil
			e.log.Info("STT loaded", "name", n.Name())
		} else {
			e.sttErr = err
			e.log.Warn("STT not loaded", "err", err)
		}
	}
	if k := ttsKey(s.TTS); k != e.ttsKey || e.tts == nil {
		var n speech.TTS
		var err error
		if s.TTS.Backend == "openai" {
			n = &speech.OpenAITTS{Cfg: s.TTS.OpenAI}
		} else if md, ok := models.Find(s.TTS.Voice); !ok || md.Kind != models.KindTTS {
			err = fmt.Errorf("unbekannte Stimme %q", s.TTS.Voice)
		} else if !e.models.Installed(md.ID) {
			err = fmt.Errorf("Stimme %s ist nicht installiert", md.Name)
		} else {
			n, err = speech.NewSherpaPiperTTS(e.models.Path(md.ID), md.Name, s.TTS.Speaker)
		}
		if err == nil {
			if e.tts != nil {
				old := e.tts
				go old.Close()
			}
			e.tts, e.ttsKey, e.ttsErr = n, k, nil
			e.log.Info("TTS loaded", "name", n.Name())
		} else {
			e.ttsErr = err
			e.log.Warn("TTS not loaded", "err", err)
		}
	}
}

// Ready reports whether a call can be handled.
func (e *Engine) Ready() error {
	e.mu.RLock()
	defer e.mu.RUnlock()
	if e.stt == nil || e.tts == nil || !e.models.Installed("silero-vad") {
		return ErrNotReady
	}
	return nil
}

func (e *Engine) Transcribe(ctx context.Context, samples []float32, rate int) (string, error) {
	e.mu.RLock()
	stt := e.stt
	e.mu.RUnlock()
	if stt == nil {
		return "", ErrNotReady
	}
	return stt.Transcribe(ctx, samples, rate)
}

func (e *Engine) Synthesize(ctx context.Context, text string) ([]float32, int, error) {
	e.mu.RLock()
	tts, speed := e.tts, e.speed
	e.mu.RUnlock()
	if tts == nil {
		return nil, 0, ErrNotReady
	}
	return tts.Synthesize(ctx, text, speed)
}

func (e *Engine) NewVAD(minSilenceMs int) (speech.VAD, error) {
	e.mu.RLock()
	p := e.vadModel
	e.mu.RUnlock()
	if !e.models.Installed("silero-vad") {
		return nil, ErrNotReady
	}
	return (&speech.SileroFactory{Model: p}).NewVAD(minSilenceMs)
}
