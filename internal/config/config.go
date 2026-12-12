// Package config holds environment configuration and the editable runtime settings.
package config

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/johannSo/claude-call/internal/speech"
	"github.com/johannSo/claude-call/internal/store"
)

// Env is read once at startup.
type Env struct {
	Addr          string // listen address, default :8080
	PublicURL     string // externally reachable base URL, no trailing slash
	DataDir       string
	ModelsDir     string // default <DataDir>/models
	AdminPassword string
	WebDir        string // optional: serve frontend from disk instead of the embedded build
	AutoDownload  bool   // install default models on first start
	SecureCookies bool
}

func LoadEnv() (*Env, error) {
	e := &Env{
		Addr:          getenv("CLAUDE_CALL_ADDR", ":8080"),
		PublicURL:     strings.TrimRight(getenv("CLAUDE_CALL_PUBLIC_URL", "http://localhost:8080"), "/"),
		DataDir:       getenv("CLAUDE_CALL_DATA_DIR", "./data"),
		ModelsDir:     os.Getenv("CLAUDE_CALL_MODELS_DIR"),
		AdminPassword: os.Getenv("CLAUDE_CALL_ADMIN_PASSWORD"),
		WebDir:        os.Getenv("CLAUDE_CALL_WEB_DIR"),
		AutoDownload:  getenv("CLAUDE_CALL_AUTO_DOWNLOAD", "true") != "false",
	}
	if e.ModelsDir == "" {
		e.ModelsDir = filepath.Join(e.DataDir, "models")
	}
	if e.AdminPassword == "" {
		return nil, errors.New("CLAUDE_CALL_ADMIN_PASSWORD must be set")
	}
	if len(e.AdminPassword) < 8 {
		return nil, errors.New("CLAUDE_CALL_ADMIN_PASSWORD must be at least 8 characters")
	}
	u, err := url.Parse(e.PublicURL)
	if err != nil || (u.Scheme != "http" && u.Scheme != "https") || u.Host == "" {
		return nil, fmt.Errorf("CLAUDE_CALL_PUBLIC_URL is not a valid http(s) URL: %q", e.PublicURL)
	}
	e.SecureCookies = u.Scheme == "https"
	return e, nil
}

func getenv(k, def string) string {
	if v := os.Getenv(k); v != "" {
		return v
	}
	return def
}

// Settings are edited in the frontend and stored in the database.
type Settings struct {
	STT  STTSettings  `json:"stt"`
	TTS  TTSSettings  `json:"tts"`
	Call CallSettings `json:"call"`
}

type STTSettings struct {
	Backend string              `json:"backend"` // sherpa | openai
	Model   string              `json:"model"`   // catalog id for sherpa
	OpenAI  speech.OpenAIConfig `json:"openai"`
}

type TTSSettings struct {
	Backend string              `json:"backend"` // sherpa | openai
	Voice   string              `json:"voice"`   // catalog id for sherpa
	Speaker int                 `json:"speaker"`
	Speed   float32             `json:"speed"`
	OpenAI  speech.OpenAIConfig `json:"openai"`
}

type CallSettings struct {
	RingTimeoutSec   int        `json:"ring_timeout_sec"`
	ListenTimeoutSec int        `json:"listen_timeout_sec"`
	OrphanTimeoutSec int        `json:"orphan_timeout_sec"`
	SilenceMs        int        `json:"silence_ms"`
	BargeIn          bool       `json:"barge_in"`
	MaxCallsPerHour  int        `json:"max_calls_per_hour"`
	StoreTranscripts bool       `json:"store_transcripts"`
	QuietHours       QuietHours `json:"quiet_hours"`
}

type QuietHours struct {
	Enabled bool   `json:"enabled"`
	Start   string `json:"start"` // "22:00"
	End     string `json:"end"`   // "07:00"
}

func DefaultSettings() Settings {
	return Settings{
		STT: STTSettings{Backend: "sherpa", Model: "parakeet-ultra",
			OpenAI: speech.OpenAIConfig{Model: "whisper-1", Language: "de"}},
		TTS: TTSSettings{Backend: "sherpa", Voice: "piper-de_DE-thorsten-medium", Speed: 1.0,
			OpenAI: speech.OpenAIConfig{Model: "tts-1", Voice: "alloy"}},
		Call: CallSettings{
			RingTimeoutSec: 45, ListenTimeoutSec: 60, OrphanTimeoutSec: 90, SilenceMs: 700,
			BargeIn: true, MaxCallsPerHour: 10, StoreTranscripts: true,
			QuietHours: QuietHours{Enabled: false, Start: "22:00", End: "07:00"},
		},
	}
}

// Validate clamps and checks values.
func (s *Settings) Validate() error {
	c := &s.Call
	if c.RingTimeoutSec < 10 || c.RingTimeoutSec > 120 {
		return errors.New("Klingeldauer muss zwischen 10 und 120 Sekunden liegen")
	}
	if c.ListenTimeoutSec < 10 || c.ListenTimeoutSec > 300 {
		return errors.New("Zuhör-Timeout muss zwischen 10 und 300 Sekunden liegen")
	}
	if c.OrphanTimeoutSec < 30 || c.OrphanTimeoutSec > 600 {
		return errors.New("Wartezeit auf Claude muss zwischen 30 und 600 Sekunden liegen")
	}
	if c.SilenceMs < 300 || c.SilenceMs > 3000 {
		return errors.New("Stille-Schwelle muss zwischen 300 und 3000 ms liegen")
	}
	if c.MaxCallsPerHour < 0 || c.MaxCallsPerHour > 1000 {
		return errors.New("Anruflimit ungültig")
	}
	if c.QuietHours.Enabled {
		if _, err := time.Parse("15:04", c.QuietHours.Start); err != nil {
			return errors.New("Ruhezeit-Beginn muss HH:MM sein")
		}
		if _, err := time.Parse("15:04", c.QuietHours.End); err != nil {
			return errors.New("Ruhezeit-Ende muss HH:MM sein")
		}
	}
	if s.TTS.Speed < 0.5 || s.TTS.Speed > 2 {
		return errors.New("Sprechtempo muss zwischen 0,5 und 2 liegen")
	}
	for _, b := range []string{s.STT.Backend, s.TTS.Backend} {
		if b != "sherpa" && b != "openai" {
			return fmt.Errorf("unbekanntes Backend %q", b)
		}
	}
	if s.STT.Backend == "openai" && s.STT.OpenAI.BaseURL == "" {
		return errors.New("STT: Basis-URL fehlt")
	}
	if s.TTS.Backend == "openai" && s.TTS.OpenAI.BaseURL == "" {
		return errors.New("TTS: Basis-URL fehlt")
	}
	return nil
}

// InQuietHours reports whether t falls in the configured quiet window (local time).
func (q QuietHours) InQuietHours(t time.Time) bool {
	if !q.Enabled {
		return false
	}
	st, err1 := time.Parse("15:04", q.Start)
	en, err2 := time.Parse("15:04", q.End)
	if err1 != nil || err2 != nil {
		return false
	}
	m := t.Hour()*60 + t.Minute()
	s := st.Hour()*60 + st.Minute()
	e := en.Hour()*60 + en.Minute()
	if s <= e {
		return m >= s && m < e
	}
	return m >= s || m < e
}

// SettingsStore caches settings and notifies listeners on change.
type SettingsStore struct {
	st        *store.Store
	mu        sync.RWMutex
	cur       Settings
	listeners []func(old, new Settings)
}

const settingsKey = "settings"

func NewSettingsStore(ctx context.Context, st *store.Store) (*SettingsStore, error) {
	s := &SettingsStore{st: st, cur: DefaultSettings()}
	raw, err := st.GetSetting(ctx, settingsKey)
	if err == nil {
		// Unmarshal over defaults so new fields get default values.
		if err := json.Unmarshal([]byte(raw), &s.cur); err != nil {
			return nil, fmt.Errorf("settings corrupt: %w", err)
		}
	} else if !errors.Is(err, store.ErrNotFound) {
		return nil, err
	}
	return s, nil
}

func (s *SettingsStore) Get() Settings {
	s.mu.RLock()
	defer s.mu.RUnlock()
	return s.cur
}

func (s *SettingsStore) OnChange(f func(old, new Settings)) {
	s.mu.Lock()
	s.listeners = append(s.listeners, f)
	s.mu.Unlock()
}

func (s *SettingsStore) Put(ctx context.Context, n Settings) error {
	if err := n.Validate(); err != nil {
		return err
	}
	b, _ := json.Marshal(n)
	if err := s.st.PutSetting(ctx, settingsKey, string(b)); err != nil {
		return err
	}
	s.mu.Lock()
	old := s.cur
	s.cur = n
	ls := append([]func(old, new Settings){}, s.listeners...)
	s.mu.Unlock()
	for _, f := range ls {
		f(old, n)
	}
	return nil
}
