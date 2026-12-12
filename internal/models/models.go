// Package models knows the downloadable speech models and installs them into the data dir.
package models

import (
	"archive/tar"
	"compress/bzip2"
	"context"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"os"
	"path/filepath"
	"strings"
	"sync"
	"time"

	"github.com/johannSo/claude-call/internal/events"
)

type Kind string

const (
	KindSTT Kind = "stt"
	KindTTS Kind = "tts"
	KindVAD Kind = "vad"
)

// Model is one entry of the catalog.
type Model struct {
	ID          string   `json:"id"`
	Kind        Kind     `json:"kind"`
	Name        string   `json:"name"`
	Description string   `json:"description"`
	Languages   string   `json:"languages"`
	SizeBytes   int64    `json:"size_bytes"`
	URL         string   `json:"-"`
	Dir         string   `json:"-"` // directory below the models dir
	Files       []string `json:"-"` // required files (relative to Dir) to count as installed
	Speakers    int      `json:"speakers,omitempty"`
}

const rel = "https://github.com/k2-fsa/sherpa-onnx/releases/download/"

func piper(voice, name, desc string, size int64, speakers int) Model {
	d := "vits-piper-" + voice
	return Model{
		ID: "piper-" + voice, Kind: KindTTS, Name: name, Description: desc, Languages: "de",
		SizeBytes: size, URL: rel + "tts-models/" + d + ".tar.bz2", Dir: d,
		Files: []string{voice + ".onnx", "tokens.txt", "espeak-ng-data"}, Speakers: speakers,
	}
}

// Catalog lists every model Claude Call can install.
var Catalog = []Model{
	{
		ID: "silero-vad", Kind: KindVAD, Name: "Silero VAD", Description: "Sprach-/Pausenerkennung",
		Languages: "alle", SizeBytes: 643854, URL: rel + "asr-models/silero_vad.onnx",
		Dir: "silero-vad", Files: []string{"silero_vad.onnx"},
	},
	{
		ID: "parakeet-ultra", Kind: KindSTT, Name: "Parakeet Ultra (int8)",
		Description: "Moondream-Nachtraining von Parakeet-TDT 0.6B v3. Schnell auf CPU, 25 europäische Sprachen.",
		Languages:   "de, en, fr, es, it, nl, pl, … (25)", SizeBytes: 487134290,
		URL:   rel + "asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra-int8.tar.bz2",
		Dir:   "sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra-int8",
		Files: []string{"encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"},
	},
	{
		ID: "parakeet-tdt-v3", Kind: KindSTT, Name: "Parakeet-TDT 0.6B v3 (int8)",
		Description: "NVIDIA-Originalmodell, Basis von Parakeet Ultra.",
		Languages:   "de, en, fr, es, it, nl, pl, … (25)", SizeBytes: 487211443,
		URL:   rel + "asr-models/sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8.tar.bz2",
		Dir:   "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8",
		Files: []string{"encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"},
	},
	piper("de_DE-thorsten-medium", "Thorsten (mittel)", "Männlich, klar, gute Qualität", 67214254, 1),
	piper("de_DE-thorsten-high", "Thorsten (hoch)", "Männlich, beste Qualität, etwas langsamer", 115591546, 1),
	piper("de_DE-thorsten_emotional-medium", "Thorsten emotional", "Männlich, 8 Stimmungen als Sprecher", 80215792, 8),
	piper("de_DE-kerstin-low", "Kerstin", "Weiblich", 67107768, 1),
	piper("de_DE-ramona-low", "Ramona", "Weiblich", 67084795, 1),
	piper("de_DE-eva_k-x_low", "Eva K.", "Weiblich, sehr klein", 26521242, 1),
	piper("de_DE-karlsson-low", "Karlsson", "Männlich", 67100500, 1),
	piper("de_DE-pavoque-low", "Pavoque", "Männlich", 67113377, 1),
}

// Defaults are installed automatically on first start.
var Defaults = []string{"silero-vad", "parakeet-ultra", "piper-de_DE-thorsten-medium"}

func Find(id string) (Model, bool) {
	for _, m := range Catalog {
		if m.ID == id {
			return m, true
		}
	}
	return Model{}, false
}

// Status is a catalog entry plus install state.
type Status struct {
	Model
	Installed   bool    `json:"installed"`
	Downloading bool    `json:"downloading"`
	Progress    float64 `json:"progress"` // 0..1
	Error       string  `json:"error,omitempty"`
}

type job struct {
	done, total int64
	err         string
	running     bool
}

// Manager installs models into Root.
type Manager struct {
	Root string
	bus  *events.Bus
	log  *slog.Logger

	mu   sync.Mutex
	jobs map[string]*job
}

func NewManager(root string, bus *events.Bus, log *slog.Logger) *Manager {
	return &Manager{Root: root, bus: bus, log: log, jobs: map[string]*job{}}
}

// Path returns the install directory of a model.
func (m *Manager) Path(id string) string {
	md, _ := Find(id)
	return filepath.Join(m.Root, md.Dir)
}

func (m *Manager) Installed(id string) bool {
	md, ok := Find(id)
	if !ok {
		return false
	}
	for _, f := range md.Files {
		if _, err := os.Stat(filepath.Join(m.Root, md.Dir, f)); err != nil {
			return false
		}
	}
	return true
}

func (m *Manager) List() []Status {
	m.mu.Lock()
	defer m.mu.Unlock()
	out := make([]Status, 0, len(Catalog))
	for _, md := range Catalog {
		s := Status{Model: md, Installed: m.Installed(md.ID)}
		if j := m.jobs[md.ID]; j != nil {
			s.Downloading = j.running
			s.Error = j.err
			if j.total > 0 {
				s.Progress = float64(j.done) / float64(j.total)
			}
		}
		out = append(out, s)
	}
	return out
}

// Download starts an async install. It is a no-op if already installed or running.
func (m *Manager) Download(id string) error {
	md, ok := Find(id)
	if !ok {
		return fmt.Errorf("unknown model %q", id)
	}
	m.mu.Lock()
	if j := m.jobs[id]; j != nil && j.running {
		m.mu.Unlock()
		return nil
	}
	if m.Installed(id) {
		m.mu.Unlock()
		return nil
	}
	j := &job{running: true, total: md.SizeBytes}
	m.jobs[id] = j
	m.mu.Unlock()
	go func() {
		err := m.install(context.Background(), md, j)
		m.mu.Lock()
		j.running = false
		if err != nil {
			j.err = err.Error()
		}
		m.mu.Unlock()
		if err != nil {
			m.log.Error("model download failed", "model", id, "err", err)
		} else {
			m.log.Info("model installed", "model", id)
		}
		m.publish(md.ID)
	}()
	m.publish(md.ID)
	return nil
}

// Wait blocks until no download for id is running.
func (m *Manager) Wait(ctx context.Context, id string) error {
	for {
		m.mu.Lock()
		j := m.jobs[id]
		running := j != nil && j.running
		var errStr string
		if j != nil {
			errStr = j.err
		}
		m.mu.Unlock()
		if !running {
			if errStr != "" {
				return errors.New(errStr)
			}
			return nil
		}
		select {
		case <-ctx.Done():
			return ctx.Err()
		case <-time.After(500 * time.Millisecond):
		}
	}
}

// Delete removes an installed model.
func (m *Manager) Delete(id string) error {
	md, ok := Find(id)
	if !ok {
		return fmt.Errorf("unknown model %q", id)
	}
	err := os.RemoveAll(filepath.Join(m.Root, md.Dir))
	m.publish(id)
	return err
}

func (m *Manager) publish(id string) {
	for _, s := range m.List() {
		if s.ID == id {
			m.bus.Publish("model", s)
		}
	}
}

type countingReader struct {
	r      io.Reader
	onRead func(n int)
}

func (c *countingReader) Read(p []byte) (int, error) {
	n, err := c.r.Read(p)
	if n > 0 {
		c.onRead(n)
	}
	return n, err
}

func (m *Manager) install(ctx context.Context, md Model, j *job) error {
	if err := os.MkdirAll(m.Root, 0o755); err != nil {
		return err
	}
	req, err := http.NewRequestWithContext(ctx, http.MethodGet, md.URL, nil)
	if err != nil {
		return err
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	if resp.StatusCode != http.StatusOK {
		return fmt.Errorf("download %s: %s", md.URL, resp.Status)
	}
	if resp.ContentLength > 0 {
		m.mu.Lock()
		j.total = resp.ContentLength
		m.mu.Unlock()
	}
	lastPub := time.Now()
	body := &countingReader{r: resp.Body, onRead: func(n int) {
		m.mu.Lock()
		j.done += int64(n)
		m.mu.Unlock()
		if time.Since(lastPub) > 500*time.Millisecond {
			lastPub = time.Now()
			m.publish(md.ID)
		}
	}}

	tmp, err := os.MkdirTemp(m.Root, ".download-*")
	if err != nil {
		return err
	}
	defer os.RemoveAll(tmp)

	if strings.HasSuffix(md.URL, ".tar.bz2") {
		if err := untar(tar.NewReader(bzip2.NewReader(body)), tmp); err != nil {
			return err
		}
		// Archives contain one top-level dir named like md.Dir.
		src := filepath.Join(tmp, md.Dir)
		if _, err := os.Stat(src); err != nil {
			return fmt.Errorf("archive does not contain %s", md.Dir)
		}
		dst := filepath.Join(m.Root, md.Dir)
		os.RemoveAll(dst)
		return os.Rename(src, dst)
	}
	// Single file.
	dstDir := filepath.Join(m.Root, md.Dir)
	if err := os.MkdirAll(dstDir, 0o755); err != nil {
		return err
	}
	tmpFile := filepath.Join(tmp, md.Files[0])
	f, err := os.Create(tmpFile)
	if err != nil {
		return err
	}
	if _, err := io.Copy(f, body); err != nil {
		f.Close()
		return err
	}
	if err := f.Close(); err != nil {
		return err
	}
	return os.Rename(tmpFile, filepath.Join(dstDir, md.Files[0]))
}

func untar(tr *tar.Reader, dst string) error {
	for {
		h, err := tr.Next()
		if err == io.EOF {
			return nil
		}
		if err != nil {
			return err
		}
		name := filepath.Clean(h.Name)
		if strings.HasPrefix(name, "..") || filepath.IsAbs(name) {
			return fmt.Errorf("unsafe path in archive: %s", h.Name)
		}
		p := filepath.Join(dst, name)
		switch h.Typeflag {
		case tar.TypeDir:
			if err := os.MkdirAll(p, 0o755); err != nil {
				return err
			}
		case tar.TypeReg:
			if err := os.MkdirAll(filepath.Dir(p), 0o755); err != nil {
				return err
			}
			f, err := os.OpenFile(p, os.O_CREATE|os.O_WRONLY|os.O_TRUNC, 0o644)
			if err != nil {
				return err
			}
			if _, err := io.Copy(f, tr); err != nil {
				f.Close()
				return err
			}
			if err := f.Close(); err != nil {
				return err
			}
		default:
			// symlinks etc. are not needed by any catalog model; skip them.
		}
	}
}
