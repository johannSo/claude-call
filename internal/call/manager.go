// Package call implements the call state machine: ringing → active (speaking/listening/thinking) → ended.
package call

import (
	"context"
	"errors"
	"fmt"
	"log/slog"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/johannSo/claude-call/internal/config"
	"github.com/johannSo/claude-call/internal/events"
	"github.com/johannSo/claude-call/internal/push"
	"github.com/johannSo/claude-call/internal/speech"
	"github.com/johannSo/claude-call/internal/store"
)

var (
	ErrBusy        = errors.New("busy")
	ErrNoDevice    = errors.New("Kein Gerät gekoppelt oder kein Gerät mit UnifiedPush gefunden")
	ErrQuietHours  = errors.New("Ruhezeit ist aktiv")
	ErrRateLimited = errors.New("Anruflimit pro Stunde erreicht")
	ErrNotFound    = errors.New("Anruf nicht gefunden")
)

// Voice is what a call needs from the speech engine.
type Voice interface {
	Ready() error
	Transcribe(ctx context.Context, samples []float32, rate int) (string, error)
	Synthesize(ctx context.Context, text string) ([]float32, int, error)
	NewVAD(minSilenceMs int) (speech.VAD, error)
}

// Pusher delivers UnifiedPush messages.
type Pusher interface {
	Send(ctx context.Context, d *store.Device, msg push.Message, ttl time.Duration, urgent bool) error
}

// DesktopState is what the hub knows about a desktop's event connection.
type DesktopState struct{ Connected, Active, DND bool }

// Desktops gives the manager access to connected desktops.
type Desktops interface {
	State(deviceID string) DesktopState
	Send(deviceID string, v any) bool // false, wenn nicht verbunden oder der Versand scheitert
}

type Manager struct {
	st       *store.Store
	voice    Voice
	push     Pusher
	bus      *events.Bus
	settings *config.SettingsStore
	log      *slog.Logger

	// testCallSettings overrides validated settings in unit tests (tiny timeouts).
	testCallSettings *config.CallSettings

	mu       sync.Mutex
	calls    map[string]*Call
	byDevice map[string]*Call
	closing  bool
}

func NewManager(st *store.Store, v Voice, p Pusher, bus *events.Bus, s *config.SettingsStore, log *slog.Logger) *Manager {
	return &Manager{st: st, voice: v, push: p, bus: bus, settings: s, log: log,
		calls: map[string]*Call{}, byDevice: map[string]*Call{}}
}

type StartOptions struct {
	Device     string // id or name; empty = most recently seen device with push
	Reason     string
	Source     string // mcp | test
	ClientName string
}

// Start creates a call and makes the phone ring.
func (m *Manager) Start(ctx context.Context, o StartOptions) (*Call, error) {
	if err := m.voice.Ready(); err != nil {
		return nil, err
	}
	s := m.settings.Get()
	if o.Source == "mcp" {
		if s.Call.QuietHours.InQuietHours(time.Now()) {
			return nil, ErrQuietHours
		}
		if s.Call.MaxCallsPerHour > 0 {
			n, err := m.st.CountCallsSince(ctx, time.Now().Add(-time.Hour))
			if err != nil {
				return nil, err
			}
			if n >= s.Call.MaxCallsPerHour {
				return nil, ErrRateLimited
			}
		}
	}
	cs := s.Call
	if m.testCallSettings != nil {
		cs = *m.testCallSettings
	}
	dev, err := m.pickDevice(ctx, o.Device)
	if err != nil {
		return nil, err
	}

	m.mu.Lock()
	if m.closing {
		m.mu.Unlock()
		return nil, errors.New("server is shutting down")
	}
	if _, busy := m.byDevice[dev.ID]; busy {
		m.mu.Unlock()
		return nil, ErrBusy
	}
	reason := strings.TrimSpace(o.Reason)
	if reason == "" {
		reason = "Claude möchte mit dir sprechen"
	}
	if len([]rune(reason)) > 200 {
		reason = string([]rune(reason)[:200])
	}
	c := newCall(m, store.NewID(), dev, reason, o.Source, o.ClientName, cs)
	m.calls[c.ID] = c
	m.byDevice[dev.ID] = c
	m.mu.Unlock()

	rec := &store.CallRecord{ID: c.ID, DeviceID: dev.ID, Source: o.Source, ClientName: o.ClientName,
		Reason: reason, Status: string(StatusRinging), CreatedAt: c.CreatedAt}
	if err := m.st.InsertCall(ctx, rec); err != nil {
		m.forget(c)
		return nil, err
	}
	m.publishCall(c)
	go c.watchdog()

	ring := time.Duration(cs.RingTimeoutSec) * time.Second
	err = m.push.Send(ctx, dev, push.Message{Type: "incoming_call", CallID: c.ID, Reason: reason,
		ExpiresAt: time.Now().Add(ring).UTC()}, ring, true)
	if err != nil {
		m.log.Warn("push failed", "call", c.ID, "device", dev.Name, "err", err)
		c.end("push_failed")
		return nil, fmt.Errorf("Push an %s fehlgeschlagen: %w", dev.Name, err)
	}
	m.log.Info("call ringing", "call", c.ID, "device", dev.Name, "source", o.Source)
	return c, nil
}

func (m *Manager) pickDevice(ctx context.Context, hint string) (*store.Device, error) {
	devs, err := m.st.ListDevices(ctx)
	if err != nil {
		return nil, err
	}
	hint = strings.TrimSpace(strings.ToLower(hint))
	var candidates []*store.Device
	for _, d := range devs {
		if d.PushEndpoint == "" || d.PushStatus == "gone" {
			continue
		}
		if hint == "" || strings.ToLower(d.ID) == hint || strings.ToLower(d.Name) == hint {
			candidates = append(candidates, d)
		}
	}
	if len(candidates) == 0 {
		if hint != "" {
			return nil, fmt.Errorf("Gerät %q nicht gefunden oder ohne UnifiedPush", hint)
		}
		return nil, ErrNoDevice
	}
	sort.SliceStable(candidates, func(i, j int) bool {
		a, b := candidates[i].LastSeenAt, candidates[j].LastSeenAt
		if a == nil {
			return false
		}
		if b == nil {
			return true
		}
		return a.After(*b)
	})
	return candidates[0], nil
}

// Get returns a live call.
func (m *Manager) Get(id string) (*Call, bool) {
	m.mu.Lock()
	defer m.mu.Unlock()
	c, ok := m.calls[id]
	return c, ok
}

// Active lists live calls.
func (m *Manager) Active() []Snapshot {
	m.mu.Lock()
	cs := make([]*Call, 0, len(m.calls))
	for _, c := range m.calls {
		cs = append(cs, c)
	}
	m.mu.Unlock()
	out := make([]Snapshot, 0, len(cs))
	for _, c := range cs {
		out = append(out, c.Snapshot())
	}
	sort.Slice(out, func(i, j int) bool { return out[i].CreatedAt.Before(out[j].CreatedAt) })
	return out
}

// ActiveForDevice returns the live call of a device, if any.
func (m *Manager) ActiveForDevice(deviceID string) (*Call, bool) {
	m.mu.Lock()
	defer m.mu.Unlock()
	c, ok := m.byDevice[deviceID]
	return c, ok
}

func (m *Manager) forget(c *Call) {
	m.mu.Lock()
	defer m.mu.Unlock()
	delete(m.calls, c.ID)
	if m.byDevice[c.DeviceID] == c {
		delete(m.byDevice, c.DeviceID)
	}
}

func (m *Manager) publishCall(c *Call) {
	m.bus.Publish("call", c.Snapshot())
}

// Shutdown ends every live call.
func (m *Manager) Shutdown() {
	m.mu.Lock()
	m.closing = true
	cs := make([]*Call, 0, len(m.calls))
	for _, c := range m.calls {
		cs = append(cs, c)
	}
	m.mu.Unlock()
	for _, c := range cs {
		c.end("server_shutdown")
	}
}

// StartTestCall rings a device with the built-in echo bot (no Claude involved).
func (m *Manager) StartTestCall(ctx context.Context, deviceID string) (*Call, error) {
	c, err := m.Start(ctx, StartOptions{Device: deviceID, Reason: "Testanruf von Claude Call", Source: "test", ClientName: "Echo-Bot"})
	if err != nil {
		return nil, err
	}
	go runEchoBot(c)
	return c, nil
}

func runEchoBot(c *Call) {
	ctx := context.Background()
	if st := c.WaitAnswered(ctx); st != "answered" {
		return
	}
	t, err := c.SpeakAndListen(ctx, "Hallo, hier ist der Testanruf von Claude Call. Sag etwas, und ich wiederhole es. Sag auflegen, um das Gespräch zu beenden.")
	silences := 0
	for i := 0; i < 30 && err == nil; i++ {
		switch t.Status {
		case TurnOK, TurnUserSpokeFirst:
			silences = 0
			if wantsHangup(t.UserSaid) {
				c.Hangup(ctx, "Alles klar. Tschüss!")
				return
			}
			t, err = c.SpeakAndListen(ctx, "Du hast gesagt: "+t.UserSaid)
		case TurnSilence:
			silences++
			if silences >= 2 {
				c.Hangup(ctx, "Ich höre nichts mehr. Ich lege jetzt auf.")
				return
			}
			t, err = c.SpeakAndListen(ctx, "Bist du noch da?")
		default:
			return
		}
	}
	c.Hangup(ctx, "Das reicht für einen Test. Tschüss!")
}

func wantsHangup(said string) bool {
	for _, w := range strings.FieldsFunc(strings.ToLower(said), func(r rune) bool {
		return !(r >= 'a' && r <= 'z' || r == 'ü' || r == 'ö' || r == 'ä' || r == 'ß')
	}) {
		switch w {
		case "auflegen", "tschüss", "tschüs", "ende", "beenden", "bye":
			return true
		}
	}
	return false
}
