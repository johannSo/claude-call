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

	"github.com/johannSo/claude-call/internal/agent"
	"github.com/johannSo/claude-call/internal/config"
	"github.com/johannSo/claude-call/internal/events"
	"github.com/johannSo/claude-call/internal/push"
	"github.com/johannSo/claude-call/internal/speech"
	"github.com/johannSo/claude-call/internal/store"
)

var (
	ErrBusy        = errors.New("busy")
	ErrNoDevice    = errors.New("Kein Gerät erreichbar: kein Handy mit UnifiedPush und kein verbundener Desktop")
	ErrQuietHours  = errors.New("Ruhezeit ist aktiv")
	ErrRateLimited = errors.New("Anruflimit pro Stunde erreicht")
	ErrNotFound    = errors.New("Anruf nicht gefunden")

	ErrAnsweredElsewhere = errors.New("Anruf wurde auf einem anderen Gerät angenommen")
	ErrNotRinging        = errors.New("Anruf klingelt nicht mehr")

	errDesktopUnreachable = errors.New("Desktop nicht erreichbar")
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

// DesktopState is what the hub knows about a desktop's event connection. PresenceKnown is
// false until the connection reported its presence; until then Active and DND mean nothing.
type DesktopState struct{ Connected, PresenceKnown, Active, DND bool }

// Desktops gives the manager access to connected desktops.
type Desktops interface {
	State(deviceID string) DesktopState
	Send(deviceID string, v any) bool // false, wenn nicht verbunden oder der Versand scheitert
}

type Manager struct {
	st       *store.Store
	voice    Voice
	push     Pusher
	desktops Desktops
	bus      *events.Bus
	settings *config.SettingsStore
	log      *slog.Logger

	// testCallSettings overrides validated settings in unit tests (tiny timeouts).
	testCallSettings *config.CallSettings

	mu      sync.Mutex
	calls   map[string]*Call
	closing bool
}

func NewManager(st *store.Store, v Voice, p Pusher, d Desktops, bus *events.Bus, s *config.SettingsStore, log *slog.Logger) *Manager {
	return &Manager{st: st, voice: v, push: p, desktops: d, bus: bus, settings: s, log: log,
		calls: map[string]*Call{}}
}

type StartOptions struct {
	Device     string // id or name; empty = every reachable device (see pickTargets)
	Reason     string
	Source     string // mcp | test
	ClientName string
	Agent      agent.Agent // who calls; zero = derived from Source and ClientName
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
	// Busy wins over "no device": check it before picking targets (and again when registering).
	if len(m.live()) > 0 {
		return nil, ErrBusy
	}
	targets, err := m.pickTargets(ctx, o.Device)
	if err != nil {
		return nil, err
	}
	targetID := ""
	if strings.TrimSpace(o.Device) != "" {
		targetID = targets[0].ID
	}

	m.mu.Lock()
	if m.closing {
		m.mu.Unlock()
		return nil, errors.New("server is shutting down")
	}
	if len(m.calls) > 0 {
		m.mu.Unlock()
		return nil, ErrBusy
	}
	if o.Agent == (agent.Agent{}) {
		o.Agent = agent.ForCall("", o.Source, o.ClientName)
	}
	reason := strings.TrimSpace(o.Reason)
	if reason == "" {
		reason = o.Agent.Name + " möchte mit dir sprechen"
	}
	if len([]rune(reason)) > 200 {
		reason = string([]rune(reason)[:200])
	}
	c := newCall(m, store.NewID(), targetID, targets, reason, o.Source, o.ClientName, o.Agent, cs)
	m.calls[c.ID] = c
	m.mu.Unlock()

	rec := &store.CallRecord{ID: c.ID, DeviceID: targetID, Source: o.Source, ClientName: o.ClientName,
		Agent: o.Agent.ID, AgentName: o.Agent.Name,
		Reason: reason, Status: string(StatusRinging), CreatedAt: c.CreatedAt}
	if err := m.st.InsertCall(ctx, rec); err != nil {
		m.forget(c)
		return nil, err
	}
	m.publishCall(c)
	go c.watchdog()

	if err := m.ring(ctx, c, targets); err != nil {
		return nil, err
	}
	m.log.Info("call ringing", "call", c.ID, "devices", len(targets), "source", o.Source)
	return c, nil
}

// ring notifies all targets in parallel: phones by push, desktops over their event connection.
// A target that cannot be reached no longer counts as ringing but is kept as unreached: a push can
// arrive despite an error, so it still gets the cancellation. If no target is left, the call ends
// with "push_failed".
func (m *Manager) ring(ctx context.Context, c *Call, targets []*store.Device) error {
	expires := c.expiresAt()
	timeout := time.Duration(c.cfg.RingTimeoutSec) * time.Second
	errs := make([]error, len(targets))
	var wg sync.WaitGroup
	for i, d := range targets {
		wg.Add(1)
		go func() {
			defer wg.Done()
			if d.Kind == store.KindDesktop {
				if !m.desktops.Send(d.ID, c.ringingEvent()) {
					errs[i] = errDesktopUnreachable
				}
				return
			}
			errs[i] = m.push.Send(ctx, d, push.Message{Type: "incoming_call", CallID: c.ID, Reason: c.Reason,
				Agent: c.Agent.ID, AgentName: c.Agent.Name, ExpiresAt: expires}, timeout, true)
		}()
	}
	wg.Wait()

	var failed, failMsgs []string
	for i, err := range errs {
		if err != nil {
			m.log.Warn("ringing failed", "call", c.ID, "device", targets[i].Name, "err", err)
			failed = append(failed, targets[i].Name)
			failMsgs = append(failMsgs, err.Error())
		}
	}
	c.resendCancel(targets)
	if len(failed) == 0 {
		return nil
	}
	c.mu.Lock()
	for i, err := range errs {
		if _, ok := c.targets[targets[i].ID]; err != nil && ok {
			delete(c.targets, targets[i].ID)
			c.unreached = append(c.unreached, targets[i])
		}
	}
	none := c.status == StatusRinging && len(c.targets) == 0
	c.mu.Unlock()
	if !none {
		m.publishCall(c)
		return nil
	}
	c.end("push_failed")
	// One line: the message reaches the user through MCP.
	return fmt.Errorf("Push an %s fehlgeschlagen: %s", strings.Join(failed, ", "), strings.Join(failMsgs, "; "))
}

// pickTargets returns the devices a new call rings on. With a hint (ID or name) only that
// device, if it can ring. Without: every phone with push and every active desktop; if there is
// no phone, every connected desktop. Desktops in "do not disturb" never ring.
func (m *Manager) pickTargets(ctx context.Context, hint string) ([]*store.Device, error) {
	devs, err := m.st.ListDevices(ctx)
	if err != nil {
		return nil, err
	}
	phoneCanRing := func(d *store.Device) bool { return d.PushEndpoint != "" && d.PushStatus != "gone" }
	hint = strings.TrimSpace(strings.ToLower(hint))
	// With a hint the presence does not matter: the device rings even in "do not disturb".
	if hint != "" {
		for _, d := range devs {
			if strings.ToLower(d.ID) != hint && strings.ToLower(d.Name) != hint {
				continue
			}
			if d.Kind == store.KindDesktop && m.desktops.State(d.ID).Connected ||
				d.Kind != store.KindDesktop && phoneCanRing(d) {
				return []*store.Device{d}, nil
			}
		}
		return nil, fmt.Errorf("Gerät %q nicht gefunden, ohne UnifiedPush oder nicht verbunden", hint)
	}

	var out, idleDesktops []*store.Device
	phones := 0
	for _, d := range devs {
		if d.Kind != store.KindDesktop {
			if phoneCanRing(d) {
				out = append(out, d)
				phones++
			}
			continue
		}
		switch s := m.desktops.State(d.ID); {
		case !s.Connected || !s.PresenceKnown || s.DND:
		case s.Active:
			out = append(out, d)
		default:
			idleDesktops = append(idleDesktops, d)
		}
	}
	if phones == 0 {
		out = append(out, idleDesktops...)
	}
	if len(out) == 0 {
		return nil, ErrNoDevice
	}
	return out, nil
}

// cancelOn tells devs to stop ringing: phones by push, desktops over their event connection.
// It returns at once; the messages go out in the background.
func (m *Manager) cancelOn(devs []*store.Device, callID, why string) {
	for _, d := range devs {
		if d.Kind == store.KindDesktop {
			go m.desktops.Send(d.ID, map[string]any{"t": "call.cancelled", "call_id": callID, "why": why})
			continue
		}
		go m.push.Send(context.Background(), d, push.Message{Type: "cancel_call", CallID: callID, Reason: why}, 60*time.Second, true)
	}
}

// DesktopChanged is called when a desktop reports its presence. A ringing call that was not
// started for one device starts ringing on the desktop if it is connected, not in "do not
// disturb" and active (or no phone rings); so does a target whose ring failed. A desktop that
// already is a target gets call.ringing again, e.g. after a reconnect; a target that goes
// inactive stays a target. A target of a call that no longer rings gets the cancellation again
// (it may have missed it while disconnected), unless it answered the call.
func (m *Manager) DesktopChanged(ctx context.Context, deviceID string) {
	d, err := m.st.GetDevice(ctx, deviceID)
	if err != nil || d.Kind != store.KindDesktop {
		return
	}
	s := m.desktops.State(deviceID)
	if !s.PresenceKnown {
		return
	}
	for _, c := range m.live() {
		c.mu.Lock()
		_, known := c.targets[deviceID]
		unreached := c.isUnreachedLocked(deviceID)
		if c.status != StatusRinging {
			c.mu.Unlock()
			if known || unreached {
				c.resendCancel([]*store.Device{d}) // skips the device that answered
			}
			continue
		}
		joins := !known && c.TargetID == "" && s.Connected && !s.DND && (s.Active || !c.ringsOnPhoneLocked())
		if joins {
			c.targets[deviceID] = d
			c.forgetUnreachedLocked(deviceID)
		}
		c.mu.Unlock()
		if !known && !joins {
			continue
		}
		if joins {
			m.log.Info("desktop joins ringing call", "call", c.ID, "device", d.Name)
			m.publishCall(c)
		}
		if s.Connected && !s.DND {
			m.desktops.Send(deviceID, c.ringingEvent())
		}
		c.resendCancel([]*store.Device{d})
	}
}

// DeviceRemoved takes a device that is being removed out of the live calls: a call it answered
// ends, a call ringing on it no longer does. A ringing call without targets left ends.
func (m *Manager) DeviceRemoved(deviceID string) {
	for _, c := range m.live() {
		c.mu.Lock()
		answered := c.answeredByLocked(deviceID)
		_, target := c.targets[deviceID]
		delete(c.targets, deviceID)
		c.forgetUnreachedLocked(deviceID)
		none := c.status == StatusRinging && len(c.targets) == 0
		c.mu.Unlock()
		switch {
		case answered:
			c.end("admin_hung_up")
		case none:
			c.end("no_answer")
		case target:
			m.publishCall(c)
		}
	}
}

// live returns the live calls.
func (m *Manager) live() []*Call {
	m.mu.Lock()
	defer m.mu.Unlock()
	cs := make([]*Call, 0, len(m.calls))
	for _, c := range m.calls {
		cs = append(cs, c)
	}
	return cs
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
	cs := m.live()
	out := make([]Snapshot, 0, len(cs))
	for _, c := range cs {
		out = append(out, c.Snapshot())
	}
	sort.Slice(out, func(i, j int) bool { return out[i].CreatedAt.Before(out[j].CreatedAt) })
	return out
}

// ActiveForDevice returns the call ringing on a device or answered by it, if any. A device
// that lost the race to another one gets nothing.
func (m *Manager) ActiveForDevice(deviceID string) (*Call, bool) {
	for _, c := range m.live() {
		if c.heldBy(deviceID) {
			return c, true
		}
	}
	return nil, false
}

func (m *Manager) forget(c *Call) {
	m.mu.Lock()
	defer m.mu.Unlock()
	delete(m.calls, c.ID)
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

// StartTestCall rings a device with the built-in echo bot (no AI involved).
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
