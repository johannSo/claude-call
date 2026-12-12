package speech

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"mime/multipart"
	"net/http"
	"strings"
	"time"

	"github.com/johannSo/claude-call/internal/audio"
)

// OpenAIConfig points at any OpenAI-compatible audio API (OpenAI, Speaches, LocalAI, ...).
type OpenAIConfig struct {
	BaseURL  string `json:"base_url"` // e.g. http://speaches:8000/v1
	APIKey   string `json:"api_key"`
	Model    string `json:"model"`
	Voice    string `json:"voice"`    // TTS only
	Language string `json:"language"` // STT only, e.g. "de"
}

var httpClient = &http.Client{Timeout: 60 * time.Second}

func (c OpenAIConfig) url(path string) string {
	return strings.TrimRight(c.BaseURL, "/") + path
}

func (c OpenAIConfig) auth(req *http.Request) {
	if c.APIKey != "" {
		req.Header.Set("Authorization", "Bearer "+c.APIKey)
	}
}

func readErr(resp *http.Response) error {
	b, _ := io.ReadAll(io.LimitReader(resp.Body, 2048))
	return fmt.Errorf("%s: %s", resp.Status, strings.TrimSpace(string(b)))
}

// OpenAISTT calls POST {base}/audio/transcriptions.
type OpenAISTT struct{ Cfg OpenAIConfig }

func (s *OpenAISTT) Name() string { return "openai:" + s.Cfg.Model }
func (s *OpenAISTT) Close()       {}

func (s *OpenAISTT) Transcribe(ctx context.Context, samples []float32, rate int) (string, error) {
	var body bytes.Buffer
	mw := multipart.NewWriter(&body)
	fw, err := mw.CreateFormFile("file", "audio.wav")
	if err != nil {
		return "", err
	}
	fw.Write(audio.EncodeWAV(samples, rate))
	mw.WriteField("model", s.Cfg.Model)
	if s.Cfg.Language != "" {
		mw.WriteField("language", s.Cfg.Language)
	}
	mw.WriteField("response_format", "json")
	mw.Close()
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, s.Cfg.url("/audio/transcriptions"), &body)
	if err != nil {
		return "", err
	}
	req.Header.Set("Content-Type", mw.FormDataContentType())
	s.Cfg.auth(req)
	resp, err := httpClient.Do(req)
	if err != nil {
		return "", err
	}
	defer resp.Body.Close()
	if resp.StatusCode/100 != 2 {
		return "", readErr(resp)
	}
	var out struct {
		Text string `json:"text"`
	}
	if err := json.NewDecoder(resp.Body).Decode(&out); err != nil {
		return "", err
	}
	return strings.TrimSpace(out.Text), nil
}

// OpenAITTS calls POST {base}/audio/speech and expects WAV back.
type OpenAITTS struct{ Cfg OpenAIConfig }

func (t *OpenAITTS) Name() string { return "openai:" + t.Cfg.Model + "/" + t.Cfg.Voice }
func (t *OpenAITTS) Close()       {}

func (t *OpenAITTS) Synthesize(ctx context.Context, text string, speed float32) ([]float32, int, error) {
	if speed <= 0 {
		speed = 1
	}
	payload, _ := json.Marshal(map[string]any{
		"model": t.Cfg.Model, "input": text, "voice": t.Cfg.Voice,
		"response_format": "wav", "speed": speed,
	})
	req, err := http.NewRequestWithContext(ctx, http.MethodPost, t.Cfg.url("/audio/speech"), bytes.NewReader(payload))
	if err != nil {
		return nil, 0, err
	}
	req.Header.Set("Content-Type", "application/json")
	t.Cfg.auth(req)
	resp, err := httpClient.Do(req)
	if err != nil {
		return nil, 0, err
	}
	defer resp.Body.Close()
	if resp.StatusCode/100 != 2 {
		return nil, 0, readErr(resp)
	}
	b, err := io.ReadAll(io.LimitReader(resp.Body, 64<<20))
	if err != nil {
		return nil, 0, err
	}
	return audio.DecodeWAV(b)
}
