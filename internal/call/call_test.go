package call

import (
	"context"
	"errors"
	"io"
	"log/slog"
	"path/filepath"
	"strings"
	"sync"
	"testing"
	"time"

	"github.com/johannSo/claude-call/internal/agent"
	"github.com/johannSo/claude-call/internal/audio"
	"github.com/johannSo/claude-call/internal/config"
	"github.com/johannSo/claude-call/internal/events"
	"github.com/johannSo/claude-call/internal/push"
	"github.com/johannSo/claude-call/internal/speech"
	"github.com/johannSo/claude-call/internal/store"
)

// --- fakes ---

type fakeVoice struct{ text string }

func (f *fakeVoice) Ready() error { return nil }
func (f *fakeVoice) Transcribe(ctx context.Context, s []float32, rate int) (string, error) {
	return f.text, nil
}
func (f *fakeVoice) Synthesize(ctx context.Context, text string) ([]float32, int, error) {
	return make([]float32, 16000*len(text)/40), 16000, nil // ~25 ms per char of silence
}
func (f *fakeVoice) NewVAD(ms int) (speech.VAD, error) { return &fakeVAD{silenceMs: ms}, nil }

// fakeVAD: loud samples = speech; silenceMs of quiet ends a segment.
type fakeVAD struct {
	silenceMs int
	inSpeech  bool
	quiet     int
	seg       []float32
}

func (v *fakeVAD) Feed(s []float32) []speech.VADEvent {
	var evs []speech.VADEvent
	loud := false
	for _, x := range s {
		if x > 0.1 || x < -0.1 {
			loud = true
			break
		}
	}
	if loud {
		if !v.inSpeech {
			v.inSpeech = true
			evs = append(evs, speech.VADEvent{Kind: speech.SpeechStart})
		}
		v.quiet = 0
		v.seg = append(v.seg, s...)
		return evs
	}
	if v.inSpeech {
		v.quiet += len(s)
		if v.quiet*1000/16000 >= v.silenceMs {
			evs = append(evs, speech.VADEvent{Kind: speech.SpeechEnd, Samples: v.seg})
			v.inSpeech, v.seg, v.quiet = false, nil, 0
		}
	}
	return evs
}
func (v *fakeVAD) Reset() { v.inSpeech, v.seg, v.quiet = false, nil, 0 }
func (v *fakeVAD) Close() {}

type fakePusher struct {
	mu   sync.Mutex
	msgs []push.Message
	to   []string // device ID per entry in msgs
	fail map[string]error
	// failType limits fail to pushes of this type, if set.
	failType string
	on       func(deviceID string, m push.Message)
	// before runs at the start of Send; it can block to make a push slow.
	before func(deviceID string, m push.Message)
}

func (p *fakePusher) Send(ctx context.Context, d *store.Device, m push.Message, ttl time.Duration, urgent bool) error {
	p.mu.Lock()
	before := p.before
	p.mu.Unlock()
	if before != nil {
		before(d.ID, m)
	}
	p.mu.Lock()
	if err := p.fail[d.ID]; err != nil && (p.failType == "" || p.failType == m.Type) {
		p.mu.Unlock()
		return err
	}
	p.msgs = append(p.msgs, m)
	p.to = append(p.to, d.ID)
	on := p.on
	p.mu.Unlock()
	if on != nil {
		go on(d.ID, m)
	}
	return nil
}

// sent returns the pushes of type typ that went to deviceID.
func (p *fakePusher) sent(deviceID, typ string) []push.Message {
	p.mu.Lock()
	defer p.mu.Unlock()
	var out []push.Message
	for i, m := range p.msgs {
		if p.to[i] == deviceID && m.Type == typ {
			out = append(out, m)
		}
	}
	return out
}

// last returns the last push that went to deviceID.
func (p *fakePusher) last(deviceID string) (push.Message, bool) {
	p.mu.Lock()
	defer p.mu.Unlock()
	for i := len(p.msgs) - 1; i >= 0; i-- {
		if p.to[i] == deviceID {
			return p.msgs[i], true
		}
	}
	return push.Message{}, false
}

type fakeDesktops struct {
	mu     sync.Mutex
	states map[string]DesktopState
	msgs   map[string][]map[string]any
	down   map[string]bool // Send fails although the state says connected
}

func (f *fakeDesktops) State(deviceID string) DesktopState {
	f.mu.Lock()
	defer f.mu.Unlock()
	return f.states[deviceID]
}

func (f *fakeDesktops) Send(deviceID string, v any) bool {
	f.mu.Lock()
	defer f.mu.Unlock()
	if !f.states[deviceID].Connected || f.down[deviceID] {
		return false
	}
	f.msgs[deviceID] = append(f.msgs[deviceID], v.(map[string]any))
	return true
}

func (f *fakeDesktops) set(deviceID string, s DesktopState) {
	f.mu.Lock()
	f.states[deviceID] = s
	f.mu.Unlock()
}

// sent returns the events of type typ that went to deviceID.
func (f *fakeDesktops) sent(deviceID, typ string) []map[string]any {
	f.mu.Lock()
	defer f.mu.Unlock()
	var out []map[string]any
	for _, m := range f.msgs[deviceID] {
		if m["t"] == typ {
			out = append(out, m)
		}
	}
	return out
}

type fakeTransport struct {
	mu     sync.Mutex
	ctrl   []map[string]any
	closed bool
	audio  int
}

func (t *fakeTransport) SendBinary(b []byte) error {
	t.mu.Lock()
	t.audio += len(b)
	t.mu.Unlock()
	return nil
}
func (t *fakeTransport) SendJSON(v any) error {
	t.mu.Lock()
	if m, ok := v.(map[string]any); ok {
		t.ctrl = append(t.ctrl, m)
	}
	t.mu.Unlock()
	return nil
}
func (t *fakeTransport) Close(string) {
	t.mu.Lock()
	t.closed = true
	t.mu.Unlock()
}

// --- harness ---

type harness struct {
	t      *testing.T
	m      *Manager
	pusher *fakePusher
	desk   *fakeDesktops
	dev    *store.Device
}

func newHarness(t *testing.T, mut func(*config.CallSettings)) *harness {
	st, err := store.Open(filepath.Join(t.TempDir(), "t.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { st.Close() })
	ctx := context.Background()
	code, _, _ := st.CreatePairingCode(ctx, time.Minute)
	dev, _, err := st.RegisterDevice(ctx, code, "phone", store.KindAndroid)
	if err != nil {
		t.Fatal(err)
	}
	st.SetDevicePush(ctx, dev.ID, "https://push.example/x", "k", "a")
	ss, _ := config.NewSettingsStore(ctx, st)
	s := ss.Get()
	s.Call.SilenceMs = 300
	if mut != nil {
		mut(&s.Call)
	}
	p := &fakePusher{fail: map[string]error{}}
	d := &fakeDesktops{states: map[string]DesktopState{}, msgs: map[string][]map[string]any{}, down: map[string]bool{}}
	m := NewManager(st, &fakeVoice{text: "hallo welt"}, p, d, events.NewBus(), ss, slog.New(slog.NewTextHandler(io.Discard, nil)))
	m.testCallSettings = &s.Call
	return &harness{t: t, m: m, pusher: p, desk: d, dev: dev}
}

// addDevice pairs another device.
func (h *harness) addDevice(name, kind string, withPush bool) *store.Device {
	ctx := context.Background()
	code, _, err := h.m.st.CreatePairingCode(ctx, time.Minute)
	if err != nil {
		h.t.Fatal(err)
	}
	d, _, err := h.m.st.RegisterDevice(ctx, code, name, kind)
	if err != nil {
		h.t.Fatal(err)
	}
	if withPush {
		if err := h.m.st.SetDevicePush(ctx, d.ID, "https://push.example/"+name, "k", "a"); err != nil {
			h.t.Fatal(err)
		}
	}
	return d
}

// answer starts a call and attaches a transport once the push arrives.
func (h *harness) start(answer bool) (*Call, *Media, *fakeTransport) {
	tr := &fakeTransport{}
	var media *Media
	ready := make(chan struct{})
	h.pusher.on = func(to string, m push.Message) {
		if m.Type != "incoming_call" || !answer || to != h.dev.ID {
			return
		}
		c, _ := h.m.Get(m.CallID)
		med, err := c.Attach(tr, CodecPCM16, h.dev.ID)
		if err != nil {
			h.t.Error(err)
		}
		media = med
		close(ready)
	}
	c, err := h.m.Start(context.Background(), StartOptions{Reason: "test", Source: "mcp"})
	if err != nil {
		h.t.Fatal(err)
	}
	if answer {
		<-ready
	}
	return c, media, tr
}

// speak feeds ~400 ms of "voice" followed by silence.
func speak(m *Media) {
	loud := make([]float32, 320)
	for i := range loud {
		loud[i] = 0.5
	}
	quiet := make([]float32, 320)
	for i := 0; i < 20; i++ {
		m.HandleAudio(audio.FloatToPCM16(loud))
	}
	for i := 0; i < 30; i++ {
		m.HandleAudio(audio.FloatToPCM16(quiet))
	}
}

func TestTurnAndSilence(t *testing.T) {
	h := newHarness(t, func(c *config.CallSettings) { c.ListenTimeoutSec = 1 })
	c, media, _ := h.start(true)
	ctx := context.Background()
	if r := c.WaitAnswered(ctx); r != "answered" {
		t.Fatal(r)
	}
	go func() {
		time.Sleep(300 * time.Millisecond)
		speak(media)
	}()
	turn, err := c.SpeakAndListen(ctx, "Hallo.")
	if err != nil || turn.Status != TurnOK || turn.UserSaid != "hallo welt" {
		t.Fatalf("%+v %v", turn, err)
	}
	start := time.Now()
	turn, err = c.SpeakAndListen(ctx, "Noch da?")
	if err != nil || turn.Status != TurnSilence {
		t.Fatalf("want silence, got %+v %v", turn, err)
	}
	if time.Since(start) > 3*time.Second {
		t.Fatalf("silence took too long: %v", time.Since(start))
	}
}

func TestUserSpokeFirst(t *testing.T) {
	h := newHarness(t, nil)
	c, media, _ := h.start(true)
	ctx := context.Background()
	c.WaitAnswered(ctx)
	c.setPhase(PhaseThinking)
	speak(media) // user talks while Claude thinks
	// Audio is processed asynchronously; on a slow machine a fixed sleep is not enough.
	deadline := time.Now().Add(5 * time.Second)
	for len(c.utter) == 0 && !c.userBusy() && time.Now().Before(deadline) {
		time.Sleep(10 * time.Millisecond)
	}
	turn, err := c.SpeakAndListen(ctx, "Das hier wird nicht gesagt.")
	if err != nil || turn.Status != TurnUserSpokeFirst || turn.Spoken || turn.UserSaid != "hallo welt" {
		t.Fatalf("%+v %v", turn, err)
	}
}

func TestUserHangupDuringListen(t *testing.T) {
	h := newHarness(t, nil)
	c, media, _ := h.start(true)
	ctx := context.Background()
	c.WaitAnswered(ctx)
	go func() {
		time.Sleep(200 * time.Millisecond)
		media.HandleControl(map[string]any{"t": "hangup"})
	}()
	turn, _ := c.SpeakAndListen(ctx, "Hallo.")
	if turn.Status != TurnUserHungUp {
		t.Fatalf("%+v", turn)
	}
	if _, ok := h.m.Get(c.ID); ok {
		t.Fatal("ended call still registered")
	}
}

func TestBusyAndNoAnswer(t *testing.T) {
	h := newHarness(t, func(c *config.CallSettings) { c.RingTimeoutSec = 1 })
	c, _, _ := h.start(false)
	if _, err := h.m.Start(context.Background(), StartOptions{Source: "mcp"}); !errors.Is(err, ErrBusy) {
		t.Fatalf("want busy, got %v", err)
	}
	if r := c.WaitAnswered(context.Background()); r != "no_answer" {
		t.Fatalf("want no_answer, got %s", r)
	}
	time.Sleep(50 * time.Millisecond)
	h.pusher.mu.Lock()
	last := h.pusher.msgs[len(h.pusher.msgs)-1]
	h.pusher.mu.Unlock()
	if last.Type != "cancel_call" {
		t.Fatalf("last push %+v", last)
	}
}

func TestOrphanedCallIsHungUp(t *testing.T) {
	h := newHarness(t, func(c *config.CallSettings) { c.OrphanTimeoutSec = 1 })
	c, media, tr := h.start(true)
	ctx := context.Background()
	c.WaitAnswered(ctx)
	go func() {
		time.Sleep(200 * time.Millisecond)
		speak(media)
	}()
	if turn, _ := c.SpeakAndListen(ctx, "Hi."); turn.Status != TurnOK {
		t.Fatalf("%+v", turn)
	}
	// Claude never calls say again.
	select {
	case <-c.Ended():
	case <-time.After(5 * time.Second):
		t.Fatal("orphaned call not ended")
	}
	if c.EndReason() != "orphaned" {
		t.Fatalf("reason %s", c.EndReason())
	}
	tr.mu.Lock()
	defer tr.mu.Unlock()
	if !tr.closed {
		t.Fatal("transport not closed")
	}
}

func TestConnectionLost(t *testing.T) {
	h := newHarness(t, nil)
	c, media, _ := h.start(true)
	c.WaitAnswered(context.Background())
	media.Detach()
	// Reconnect within grace keeps the call alive.
	if _, err := c.Attach(&fakeTransport{}, CodecPCM16, h.dev.ID); err != nil {
		t.Fatal(err)
	}
	if c.Status() != StatusActive {
		t.Fatal("call should survive reconnect")
	}
}

func TestBargeIn(t *testing.T) {
	h := newHarness(t, nil)
	c, media, tr := h.start(true)
	ctx := context.Background()
	c.WaitAnswered(ctx)
	go func() {
		time.Sleep(600 * time.Millisecond) // while the long text is playing
		speak(media)
	}()
	long := "Das ist ein sehr langer Satz, der viele Sekunden dauern wird, damit man mich unterbrechen kann. Und noch ein zweiter Satz, den niemand mehr hören wird."
	turn, err := c.SpeakAndListen(ctx, long)
	if err != nil || turn.Status != TurnOK || !turn.Interrupted {
		t.Fatalf("%+v %v", turn, err)
	}
	if turn.HeardUntil == "" || len(turn.HeardUntil) >= len(long) {
		t.Fatalf("heard_until %q", turn.HeardUntil)
	}
	tr.mu.Lock()
	defer tr.mu.Unlock()
	found := false
	for _, m := range tr.ctrl {
		if m["t"] == "stop_playback" {
			found = true
		}
	}
	if !found {
		t.Fatal("no stop_playback sent")
	}
}

// --- several target devices ---

// eventually polls cond for up to 2 s.
func eventually(t *testing.T, what string, cond func() bool) {
	t.Helper()
	deadline := time.Now().Add(2 * time.Second)
	for !cond() {
		if time.Now().After(deadline) {
			t.Fatalf("timed out waiting for %s", what)
		}
		time.Sleep(10 * time.Millisecond)
	}
}

// waitCancelPush waits for exactly one cancel_call push to deviceID and checks its reason.
func (h *harness) waitCancelPush(deviceID, why string) {
	h.t.Helper()
	eventually(h.t, "cancel_call to "+deviceID, func() bool { return len(h.pusher.sent(deviceID, "cancel_call")) > 0 })
	got := h.pusher.sent(deviceID, "cancel_call")
	if len(got) != 1 || got[0].Reason != why {
		h.t.Fatalf("cancel_call to %s: want one with reason %q, got %+v", deviceID, why, got)
	}
}

// waitCancelEvent waits for exactly one call.cancelled event to a desktop and checks why.
func (h *harness) waitCancelEvent(deviceID, why string) {
	h.t.Helper()
	eventually(h.t, "call.cancelled to "+deviceID, func() bool { return len(h.desk.sent(deviceID, "call.cancelled")) > 0 })
	got := h.desk.sent(deviceID, "call.cancelled")
	if len(got) != 1 || got[0]["why"] != why {
		h.t.Fatalf("call.cancelled to %s: want one with why %q, got %+v", deviceID, why, got)
	}
}

func (h *harness) ring(o StartOptions) *Call {
	h.t.Helper()
	if o.Source == "" {
		o.Source = "mcp"
	}
	c, err := h.m.Start(context.Background(), o)
	if err != nil {
		h.t.Fatal(err)
	}
	return c
}

func TestRingsAllPhonesAndActiveDesktops(t *testing.T) {
	h := newHarness(t, nil)
	phone2 := h.addDevice("phone2", store.KindAndroid, true)
	active := h.addDevice("desk-active", store.KindDesktop, false)
	idle := h.addDevice("desk-idle", store.KindDesktop, false)
	h.desk.set(active.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	h.desk.set(idle.ID, DesktopState{Connected: true, PresenceKnown: true})

	c := h.ring(StartOptions{Reason: "test"})
	for _, id := range []string{h.dev.ID, phone2.ID} {
		if got := h.pusher.sent(id, "incoming_call"); len(got) != 1 || got[0].CallID != c.ID {
			t.Fatalf("incoming_call to %s: %+v", id, got)
		}
	}
	rings := h.desk.sent(active.ID, "call.ringing")
	if len(rings) != 1 || rings[0]["call_id"] != c.ID || rings[0]["reason"] != "test" {
		t.Fatalf("call.ringing to active desktop: %+v", rings)
	}
	exp, err := time.Parse(time.RFC3339, rings[0]["expires_at"].(string))
	if err != nil || exp.Before(c.CreatedAt) {
		t.Fatalf("expires_at %v: %v", rings[0]["expires_at"], err)
	}
	if got := h.desk.sent(idle.ID, "call.ringing"); len(got) != 0 {
		t.Fatalf("inactive desktop rang: %+v", got)
	}
	if on := c.Snapshot().RingingOn; len(on) != 3 {
		t.Fatalf("ringing_on %v", on)
	}
}

// Every way a device learns about a call names the harness that calls.
func TestCallNamesItsAgent(t *testing.T) {
	h := newHarness(t, nil)
	desk := h.addDevice("desk", store.KindDesktop, false)
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})

	// "CI-Runner" is the name of the access token; the client itself is Codex.
	c := h.ring(StartOptions{Source: "mcp", ClientName: "CI-Runner", Agent: agent.Agent{ID: "codex", Name: "Codex"}})
	push := h.pusher.sent(h.dev.ID, "incoming_call")
	if len(push) != 1 || push[0].Agent != "codex" || push[0].AgentName != "Codex" || push[0].Reason != "Codex möchte mit dir sprechen" {
		t.Fatalf("incoming_call: %+v", push)
	}
	ring := h.desk.sent(desk.ID, "call.ringing")
	if len(ring) != 1 || ring[0]["agent"] != "codex" || ring[0]["agent_name"] != "Codex" {
		t.Fatalf("call.ringing: %+v", ring)
	}
	if s := c.Snapshot(); s.Agent != "codex" || s.AgentName != "Codex" || s.ClientName != "CI-Runner" {
		t.Fatalf("snapshot: %+v", s)
	}
	rec, err := h.m.st.GetCall(context.Background(), c.ID)
	if err != nil || rec.Agent != "codex" || rec.AgentName != "Codex" {
		t.Fatalf("record: %+v, %v", rec, err)
	}
}

func TestInactiveDesktopRingsWhenNoPhone(t *testing.T) {
	h := newHarness(t, nil)
	h.m.st.DeleteDevice(context.Background(), h.dev.ID)
	idle := h.addDevice("desk-idle", store.KindDesktop, false)
	dnd := h.addDevice("desk-dnd", store.KindDesktop, false)
	h.desk.set(idle.ID, DesktopState{Connected: true, PresenceKnown: true})
	h.desk.set(dnd.ID, DesktopState{Connected: true, PresenceKnown: true, DND: true})

	c := h.ring(StartOptions{})
	if got := h.desk.sent(idle.ID, "call.ringing"); len(got) != 1 || got[0]["call_id"] != c.ID {
		t.Fatalf("inactive desktop did not ring: %+v", got)
	}
	if got := h.desk.sent(dnd.ID, "call.ringing"); len(got) != 0 {
		t.Fatalf("DND desktop rang: %+v", got)
	}
}

func TestDNDDesktopNeverRings(t *testing.T) {
	h := newHarness(t, nil)
	h.m.st.DeleteDevice(context.Background(), h.dev.ID)
	dnd := h.addDevice("desk-dnd", store.KindDesktop, false)
	h.desk.set(dnd.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true, DND: true})

	if _, err := h.m.Start(context.Background(), StartOptions{Source: "mcp"}); err != ErrNoDevice {
		t.Fatalf("want ErrNoDevice, got %v", err)
	}
}

func TestHintRingsOnlyThatDevice(t *testing.T) {
	h := newHarness(t, nil)
	phone2 := h.addDevice("phone2", store.KindAndroid, true)

	c := h.ring(StartOptions{Device: "phone2"})
	if got := h.pusher.sent(phone2.ID, "incoming_call"); len(got) != 1 {
		t.Fatalf("phone2 pushes: %+v", got)
	}
	if got := h.pusher.sent(h.dev.ID, "incoming_call"); len(got) != 0 {
		t.Fatalf("phone 1 rang: %+v", got)
	}
	if c.TargetID != phone2.ID {
		t.Fatalf("TargetID %q", c.TargetID)
	}
}

func TestConcurrentAcceptExactlyOneWins(t *testing.T) {
	h := newHarness(t, nil)
	phone2 := h.addDevice("phone2", store.KindAndroid, true)
	c := h.ring(StartOptions{})

	ids := []string{h.dev.ID, phone2.ID}
	errs := make([]error, 20)
	var wg sync.WaitGroup
	for i := range errs {
		wg.Add(1)
		go func() {
			defer wg.Done()
			errs[i] = c.AcceptBy(ids[i%2])
		}()
	}
	wg.Wait()

	winner := c.AnsweredBy()
	loser := phone2.ID
	if winner == phone2.ID {
		loser = h.dev.ID
	} else if winner != h.dev.ID {
		t.Fatalf("answered by %q", winner)
	}
	for i, err := range errs {
		if ids[i%2] == winner && err != nil {
			t.Fatalf("winner call %d: %v", i, err)
		}
		if ids[i%2] == loser && err != ErrAnsweredElsewhere {
			t.Fatalf("loser call %d: %v", i, err)
		}
	}
	h.waitCancelPush(loser, "answered_elsewhere")
	if got := h.pusher.sent(winner, "cancel_call"); len(got) != 0 {
		t.Fatalf("winner got cancel_call: %+v", got)
	}
	rec, err := h.m.st.GetCall(context.Background(), c.ID)
	if err != nil || rec.AnsweredBy != winner {
		t.Fatalf("stored answered_by %+v %v", rec, err)
	}
}

func TestDeclineEndsEverywhere(t *testing.T) {
	h := newHarness(t, nil)
	phone2 := h.addDevice("phone2", store.KindAndroid, true)
	desk := h.addDevice("desk", store.KindDesktop, false)
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	c := h.ring(StartOptions{})

	if err := c.DeclineBy(h.dev.ID); err != nil {
		t.Fatal(err)
	}
	if r := c.WaitAnswered(context.Background()); r != "declined" {
		t.Fatalf("want declined, got %s", r)
	}
	h.waitCancelPush(phone2.ID, "declined")
	h.waitCancelEvent(desk.ID, "declined")
	if got := h.pusher.sent(h.dev.ID, "cancel_call"); len(got) != 0 {
		t.Fatalf("declining phone got cancel_call: %+v", got)
	}
	if err := c.DeclineBy(phone2.ID); err != ErrNotRinging {
		t.Fatalf("second decline: want ErrNotRinging, got %v", err)
	}
}

func TestRingTimeoutCancelsWithTimeout(t *testing.T) {
	h := newHarness(t, func(c *config.CallSettings) { c.RingTimeoutSec = 1 })
	phone2 := h.addDevice("phone2", store.KindAndroid, true)
	c := h.ring(StartOptions{})

	if r := c.WaitAnswered(context.Background()); r != "no_answer" {
		t.Fatalf("want no_answer, got %s", r)
	}
	h.waitCancelPush(h.dev.ID, "timeout")
	h.waitCancelPush(phone2.ID, "timeout")
}

func TestCallerHangupCancelsWithCallerHungUp(t *testing.T) {
	h := newHarness(t, nil)
	phone2 := h.addDevice("phone2", store.KindAndroid, true)
	desk := h.addDevice("desk", store.KindDesktop, false)
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	c := h.ring(StartOptions{})

	c.AdminHangup()
	h.waitCancelPush(h.dev.ID, "caller_hung_up")
	h.waitCancelPush(phone2.ID, "caller_hung_up")
	h.waitCancelEvent(desk.ID, "caller_hung_up")
}

func TestPushFailureToOneDeviceKeepsRinging(t *testing.T) {
	t.Run("one fails", func(t *testing.T) {
		h := newHarness(t, nil)
		h.addDevice("phone2", store.KindAndroid, true)
		h.pusher.fail[h.dev.ID] = errors.New("boom")

		c := h.ring(StartOptions{})
		if on := c.Snapshot().RingingOn; len(on) != 1 || on[0] != "phone2" {
			t.Fatalf("ringing_on %v", on)
		}
	})
	t.Run("all fail", func(t *testing.T) {
		h := newHarness(t, nil)
		phone2 := h.addDevice("phone2", store.KindAndroid, true)
		h.pusher.fail[h.dev.ID] = errors.New("boom")
		h.pusher.fail[phone2.ID] = errors.New("bang")

		ctx := context.Background()
		_, err := h.m.Start(ctx, StartOptions{Source: "mcp"})
		if err == nil {
			t.Fatal("want error")
		}
		// The message reaches the user on one line (MCP).
		if msg := err.Error(); strings.Contains(msg, "\n") || !strings.Contains(msg, "; ") {
			t.Fatalf("error not joined with \"; \": %q", msg)
		}
		recs, _, err := h.m.st.ListCalls(ctx, 1, 0)
		if err != nil || len(recs) != 1 || recs[0].EndReason != "push_failed" {
			t.Fatalf("calls %+v %v", recs, err)
		}
	})
}

func TestBusyIsGlobal(t *testing.T) {
	h := newHarness(t, nil)
	h.addDevice("phone2", store.KindAndroid, true)
	h.ring(StartOptions{Device: h.dev.ID})

	if _, err := h.m.Start(context.Background(), StartOptions{Device: "phone2", Source: "mcp"}); !errors.Is(err, ErrBusy) {
		t.Fatalf("want busy, got %v", err)
	}
}

func TestAttachBySecondDeviceIsRefused(t *testing.T) {
	h := newHarness(t, nil)
	phone2 := h.addDevice("phone2", store.KindAndroid, true)
	c := h.ring(StartOptions{})

	if err := c.AcceptBy(h.dev.ID); err != nil {
		t.Fatal(err)
	}
	if _, err := c.Attach(&fakeTransport{}, CodecPCM16, phone2.ID); !errors.Is(err, ErrAnsweredElsewhere) {
		t.Fatalf("want ErrAnsweredElsewhere, got %v", err)
	}
}

func TestBusyWinsOverNoDevice(t *testing.T) {
	h := newHarness(t, nil)
	desk := h.addDevice("desk", store.KindDesktop, false)
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	h.ring(StartOptions{Device: desk.ID})

	ctx := context.Background()
	if _, err := h.m.Start(ctx, StartOptions{Device: "gibt-es-nicht", Source: "mcp"}); !errors.Is(err, ErrBusy) {
		t.Fatalf("unknown device: want busy, got %v", err)
	}
	h.m.st.DeleteDevice(ctx, h.dev.ID)
	h.desk.set(desk.ID, DesktopState{})
	if _, err := h.m.Start(ctx, StartOptions{Source: "mcp"}); !errors.Is(err, ErrBusy) {
		t.Fatalf("no ringable device: want busy, got %v", err)
	}
}

func TestActiveForDeviceOnlyForTargetsAndAnswerer(t *testing.T) {
	h := newHarness(t, nil)
	phone2 := h.addDevice("phone2", store.KindAndroid, true)
	idle := h.addDevice("desk-idle", store.KindDesktop, false)
	h.desk.set(idle.ID, DesktopState{Connected: true, PresenceKnown: true})
	c := h.ring(StartOptions{})

	has := func(id string) bool {
		got, ok := h.m.ActiveForDevice(id)
		if ok && got != c {
			t.Fatalf("ActiveForDevice(%s) returned another call", id)
		}
		return ok
	}
	if !has(h.dev.ID) || !has(phone2.ID) {
		t.Fatal("ringing call not found for its targets")
	}
	if has(idle.ID) {
		t.Fatal("ringing call found for a device that is not a target")
	}
	if err := c.AcceptBy(h.dev.ID); err != nil {
		t.Fatal(err)
	}
	if !has(h.dev.ID) {
		t.Fatal("answered call not found for the answering device")
	}
	if has(phone2.ID) {
		t.Fatal("answered call found for the target that lost")
	}
	c.AdminHangup()
	if has(h.dev.ID) {
		t.Fatal("ended call still found")
	}
}

func TestCancelResentAfterSlowRing(t *testing.T) {
	h := newHarness(t, nil)
	phone2 := h.addDevice("phone2", store.KindAndroid, true)
	// Phone 1 answers as soon as it rings; the ring to phone 2 arrives only after its cancellation.
	h.pusher.on = func(to string, m push.Message) {
		if to != h.dev.ID || m.Type != "incoming_call" {
			return
		}
		c, _ := h.m.Get(m.CallID)
		if err := c.AcceptBy(h.dev.ID); err != nil {
			t.Error(err)
		}
	}
	h.pusher.before = func(to string, m push.Message) {
		if to != phone2.ID || m.Type != "incoming_call" {
			return
		}
		deadline := time.Now().Add(2 * time.Second)
		for len(h.pusher.sent(phone2.ID, "cancel_call")) == 0 && time.Now().Before(deadline) {
			time.Sleep(5 * time.Millisecond)
		}
	}
	c := h.ring(StartOptions{})
	if c.AnsweredBy() != h.dev.ID {
		t.Fatalf("answered by %q", c.AnsweredBy())
	}
	eventually(t, "a final cancel_call to phone2", func() bool {
		m, ok := h.pusher.last(phone2.ID)
		return ok && m.Type == "cancel_call"
	})
	for _, m := range h.pusher.sent(phone2.ID, "cancel_call") {
		if m.Reason != "answered_elsewhere" {
			t.Fatalf("cancel_call reason %q", m.Reason)
		}
	}
	time.Sleep(50 * time.Millisecond)
	if got := h.pusher.sent(h.dev.ID, "cancel_call"); len(got) != 0 {
		t.Fatalf("answering phone got cancel_call: %+v", got)
	}
}

// --- desktops joining, devices removed ---

func TestDesktopBecomingActiveJoinsRinging(t *testing.T) {
	h := newHarness(t, nil)
	desk := h.addDevice("desk", store.KindDesktop, false)
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true})
	c := h.ring(StartOptions{})
	ctx := context.Background()

	h.m.DesktopChanged(ctx, desk.ID) // still inactive, and a phone rings
	if got := h.desk.sent(desk.ID, "call.ringing"); len(got) != 0 {
		t.Fatalf("inactive desktop rang: %+v", got)
	}

	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	h.m.DesktopChanged(ctx, desk.ID)
	rings := h.desk.sent(desk.ID, "call.ringing")
	if len(rings) != 1 || rings[0]["call_id"] != c.ID || rings[0]["reason"] != c.Reason || rings[0]["expires_at"] == nil {
		t.Fatalf("call.ringing: %+v", rings)
	}
	if on := c.Snapshot().RingingOn; len(on) != 2 || on[0] != "desk" {
		t.Fatalf("ringing_on %v", on)
	}
	h.m.DesktopChanged(ctx, desk.ID)
	if on := c.Snapshot().RingingOn; len(on) != 2 {
		t.Fatalf("ringing_on after second call %v", on)
	}
}

func TestDesktopReconnectGetsRingingAgain(t *testing.T) {
	h := newHarness(t, nil)
	desk := h.addDevice("desk", store.KindDesktop, false)
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	c := h.ring(StartOptions{})

	h.desk.set(desk.ID, DesktopState{})                                                   // the connection drops …
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true}) // … and comes back
	h.m.DesktopChanged(context.Background(), desk.ID)

	rings := h.desk.sent(desk.ID, "call.ringing")
	if len(rings) != 2 || rings[0]["call_id"] != c.ID || rings[1]["call_id"] != c.ID {
		t.Fatalf("call.ringing: %+v", rings)
	}
	if on := c.Snapshot().RingingOn; len(on) != 2 || on[0] != "desk" || on[1] != "phone" {
		t.Fatalf("ringing_on %v", on)
	}
}

func TestDesktopChangedWhileActive(t *testing.T) {
	h := newHarness(t, nil)
	target := h.addDevice("desk-target", store.KindDesktop, false)
	answerer := h.addDevice("desk-answerer", store.KindDesktop, false)
	idle := h.addDevice("desk-idle", store.KindDesktop, false)
	h.desk.set(target.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	h.desk.set(answerer.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	h.desk.set(idle.ID, DesktopState{Connected: true, PresenceKnown: true})
	c := h.ring(StartOptions{})
	if err := c.AcceptBy(answerer.ID); err != nil {
		t.Fatal(err)
	}
	h.waitCancelEvent(target.ID, "answered_elsewhere")

	// The former target reconnected and missed the cancellation: it gets it again.
	h.desk.set(idle.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	ctx := context.Background()
	h.m.DesktopChanged(ctx, target.ID)
	h.m.DesktopChanged(ctx, answerer.ID)
	h.m.DesktopChanged(ctx, idle.ID)
	eventually(t, "second call.cancelled to the former target", func() bool {
		return len(h.desk.sent(target.ID, "call.cancelled")) == 2
	})
	time.Sleep(50 * time.Millisecond)
	for _, m := range h.desk.sent(target.ID, "call.cancelled") {
		if m["why"] != "answered_elsewhere" || m["call_id"] != c.ID {
			t.Fatalf("call.cancelled to the former target: %+v", m)
		}
	}
	if got := h.desk.sent(target.ID, "call.ringing"); len(got) != 1 {
		t.Fatalf("former target rang again: %+v", got)
	}
	if got := h.desk.sent(answerer.ID, "call.cancelled"); len(got) != 0 {
		t.Fatalf("answering desktop got call.cancelled: %+v", got)
	}
	if got := h.desk.sent(answerer.ID, "call.ringing"); len(got) != 1 {
		t.Fatalf("answering desktop rang again: %+v", got)
	}
	h.desk.mu.Lock()
	n := len(h.desk.msgs[idle.ID])
	h.desk.mu.Unlock()
	if n != 0 {
		t.Fatalf("idle desktop got %d messages", n)
	}
}

func TestRemovingLastTargetEndsCall(t *testing.T) {
	h := newHarness(t, nil)
	phone2 := h.addDevice("phone2", store.KindAndroid, true)
	c := h.ring(StartOptions{})

	h.m.DeviceRemoved(phone2.ID)
	if c.Status() != StatusRinging {
		t.Fatalf("status %s after removing one of two targets", c.Status())
	}
	if on := c.Snapshot().RingingOn; len(on) != 1 || on[0] != "phone" {
		t.Fatalf("ringing_on %v", on)
	}
	h.m.DeviceRemoved(h.dev.ID)
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Second)
	defer cancel()
	if r := c.WaitAnswered(ctx); r != "no_answer" {
		t.Fatalf("want no_answer, got %s", r)
	}
}

func TestRemovingAnsweringDeviceHangsUp(t *testing.T) {
	h := newHarness(t, nil)
	phone2 := h.addDevice("phone2", store.KindAndroid, true)
	c := h.ring(StartOptions{})
	if err := c.AcceptBy(h.dev.ID); err != nil {
		t.Fatal(err)
	}

	h.m.DeviceRemoved(phone2.ID) // lost the race: the call goes on
	if c.Status() != StatusActive {
		t.Fatalf("status %s after removing the other phone", c.Status())
	}
	h.m.DeviceRemoved(h.dev.ID)
	if c.Status() != StatusEnded || c.EndReason() != "admin_hung_up" {
		t.Fatalf("status %s, end reason %q", c.Status(), c.EndReason())
	}
}

func TestDNDTargetGetsNoRingAgain(t *testing.T) {
	h := newHarness(t, nil)
	desk := h.addDevice("desk", store.KindDesktop, false)
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	h.ring(StartOptions{})

	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true, DND: true})
	h.m.DesktopChanged(context.Background(), desk.ID)
	if got := h.desk.sent(desk.ID, "call.ringing"); len(got) != 1 {
		t.Fatalf("call.ringing after DND: %+v", got)
	}
}

func TestTargetedCallGainsNoDesktops(t *testing.T) {
	h := newHarness(t, nil)
	desk := h.addDevice("desk", store.KindDesktop, false)
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true})
	c := h.ring(StartOptions{Device: h.dev.Name})

	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	h.m.DesktopChanged(context.Background(), desk.ID)
	if got := h.desk.sent(desk.ID, "call.ringing"); len(got) != 0 {
		t.Fatalf("desktop rang for a targeted call: %+v", got)
	}
	if on := c.Snapshot().RingingOn; len(on) != 1 {
		t.Fatalf("ringing_on %v", on)
	}
}

func TestDNDDesktopDoesNotJoin(t *testing.T) {
	h := newHarness(t, nil)
	desk := h.addDevice("desk", store.KindDesktop, false)
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true})
	c := h.ring(StartOptions{})

	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true, DND: true})
	h.m.DesktopChanged(context.Background(), desk.ID)
	if got := h.desk.sent(desk.ID, "call.ringing"); len(got) != 0 {
		t.Fatalf("DND desktop rang: %+v", got)
	}
	if on := c.Snapshot().RingingOn; len(on) != 1 {
		t.Fatalf("ringing_on %v", on)
	}
}

func TestFailedPushTargetStillGetsCancel(t *testing.T) {
	t.Run("answered elsewhere", func(t *testing.T) {
		h := newHarness(t, nil)
		phone2 := h.addDevice("phone2", store.KindAndroid, true)
		desk := h.addDevice("desk", store.KindDesktop, false)
		h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
		// The push service reports an error for phone 1, but the message may have arrived anyway.
		h.pusher.failType = "incoming_call"
		h.pusher.fail[h.dev.ID] = errors.New("boom")
		h.desk.down[desk.ID] = true

		c := h.ring(StartOptions{})
		if on := c.Snapshot().RingingOn; len(on) != 1 || on[0] != "phone2" {
			t.Fatalf("ringing_on %v", on)
		}
		if c.Involves(h.dev.ID) || c.Involves(desk.ID) {
			t.Fatal("unreached device counts as involved")
		}
		if _, ok := h.m.ActiveForDevice(h.dev.ID); ok {
			t.Fatal("call found for an unreached device")
		}
		h.desk.mu.Lock()
		h.desk.down[desk.ID] = false
		h.desk.mu.Unlock()

		if err := c.AcceptBy(phone2.ID); err != nil {
			t.Fatal(err)
		}
		h.waitCancelPush(h.dev.ID, "answered_elsewhere")
		h.waitCancelEvent(desk.ID, "answered_elsewhere")
		if got := h.pusher.sent(phone2.ID, "cancel_call"); len(got) != 0 {
			t.Fatalf("answering phone got cancel_call: %+v", got)
		}
	})
	t.Run("all fail", func(t *testing.T) {
		h := newHarness(t, nil)
		phone2 := h.addDevice("phone2", store.KindAndroid, true)
		h.pusher.failType = "incoming_call"
		h.pusher.fail[h.dev.ID] = errors.New("boom")
		h.pusher.fail[phone2.ID] = errors.New("bang")

		if _, err := h.m.Start(context.Background(), StartOptions{Source: "mcp"}); err == nil {
			t.Fatal("want error")
		}
		h.waitCancelPush(h.dev.ID, cancelWhy("push_failed"))
		h.waitCancelPush(phone2.ID, cancelWhy("push_failed"))
	})
}

func TestUnreachedDesktopRejoinsRinging(t *testing.T) {
	h := newHarness(t, nil)
	desk := h.addDevice("desk", store.KindDesktop, false)
	h.desk.set(desk.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	h.desk.down[desk.ID] = true
	c := h.ring(StartOptions{})
	if on := c.Snapshot().RingingOn; len(on) != 1 || on[0] != "phone" {
		t.Fatalf("ringing_on %v", on)
	}

	h.desk.mu.Lock()
	h.desk.down[desk.ID] = false
	h.desk.mu.Unlock()
	h.m.DesktopChanged(context.Background(), desk.ID)
	if got := h.desk.sent(desk.ID, "call.ringing"); len(got) != 1 || got[0]["call_id"] != c.ID {
		t.Fatalf("call.ringing after reconnect: %+v", got)
	}
	if err := c.AcceptBy(h.dev.ID); err != nil {
		t.Fatal(err)
	}
	h.waitCancelEvent(desk.ID, "answered_elsewhere") // exactly one: it is no longer counted as unreached
}

func TestDesktopWithoutPresenceDoesNotRing(t *testing.T) {
	h := newHarness(t, nil)
	ctx := context.Background()
	h.m.st.DeleteDevice(ctx, h.dev.ID)
	active := h.addDevice("desk-active", store.KindDesktop, false)
	fresh := h.addDevice("desk-fresh", store.KindDesktop, false)
	h.desk.set(active.ID, DesktopState{Connected: true, PresenceKnown: true, Active: true})
	// Just connected: its presence (maybe "do not disturb") has not arrived yet.
	h.desk.set(fresh.ID, DesktopState{Connected: true})

	c := h.ring(StartOptions{})
	h.m.DesktopChanged(ctx, fresh.ID)
	if got := h.desk.sent(fresh.ID, "call.ringing"); len(got) != 0 {
		t.Fatalf("desktop without presence rang: %+v", got)
	}
	if on := c.Snapshot().RingingOn; len(on) != 1 || on[0] != "desk-active" {
		t.Fatalf("ringing_on %v", on)
	}
	c.AdminHangup()

	h.desk.set(active.ID, DesktopState{})
	if _, err := h.m.Start(ctx, StartOptions{Source: "mcp"}); err != ErrNoDevice {
		t.Fatalf("only a desktop without presence: want ErrNoDevice, got %v", err)
	}
	// An explicit hint rings it all the same.
	if c := h.ring(StartOptions{Device: fresh.ID}); c.TargetID != fresh.ID {
		t.Fatalf("TargetID %q", c.TargetID)
	}
	if got := h.desk.sent(fresh.ID, "call.ringing"); len(got) != 1 {
		t.Fatalf("hinted desktop: %+v", got)
	}
}
