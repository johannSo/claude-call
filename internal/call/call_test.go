package call

import (
	"context"
	"io"
	"log/slog"
	"path/filepath"
	"sync"
	"testing"
	"time"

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
	on   func(push.Message)
}

func (p *fakePusher) Send(ctx context.Context, d *store.Device, m push.Message, ttl time.Duration, urgent bool) error {
	p.mu.Lock()
	p.msgs = append(p.msgs, m)
	on := p.on
	p.mu.Unlock()
	if on != nil {
		go on(m)
	}
	return nil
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
	p := &fakePusher{}
	m := NewManager(st, &fakeVoice{text: "hallo welt"}, p, events.NewBus(), ss, slog.New(slog.NewTextHandler(io.Discard, nil)))
	m.testCallSettings = &s.Call
	return &harness{t: t, m: m, pusher: p, dev: dev}
}

// answer starts a call and attaches a transport once the push arrives.
func (h *harness) start(answer bool) (*Call, *Media, *fakeTransport) {
	tr := &fakeTransport{}
	var media *Media
	ready := make(chan struct{})
	h.pusher.on = func(m push.Message) {
		if m.Type != "incoming_call" || !answer {
			return
		}
		c, _ := h.m.Get(m.CallID)
		med, err := c.Attach(tr, CodecPCM16)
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
	time.Sleep(100 * time.Millisecond)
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
	if _, err := h.m.Start(context.Background(), StartOptions{Source: "mcp"}); err != ErrBusy {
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
	if _, err := c.Attach(&fakeTransport{}, CodecPCM16); err != nil {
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
