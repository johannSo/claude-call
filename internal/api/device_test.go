package api

import (
	"bytes"
	"context"
	"encoding/json"
	"io"
	"log/slog"
	"net/http"
	"net/http/httptest"
	"path/filepath"
	"sync"
	"testing"
	"time"

	"github.com/johannSo/claude-call/internal/call"
	"github.com/johannSo/claude-call/internal/config"
	"github.com/johannSo/claude-call/internal/devicehub"
	"github.com/johannSo/claude-call/internal/events"
	"github.com/johannSo/claude-call/internal/fakephone"
	"github.com/johannSo/claude-call/internal/mcpserver"
	"github.com/johannSo/claude-call/internal/models"
	"github.com/johannSo/claude-call/internal/oauth"
	"github.com/johannSo/claude-call/internal/push"
	"github.com/johannSo/claude-call/internal/speech"
	"github.com/johannSo/claude-call/internal/store"
)

type silentVoice struct{}

func (silentVoice) Ready() error { return nil }
func (silentVoice) Transcribe(context.Context, []float32, int) (string, error) {
	return "", nil
}
func (silentVoice) Synthesize(context.Context, string) ([]float32, int, error) {
	return make([]float32, 1600), 16000, nil
}
func (silentVoice) NewVAD(int) (speech.VAD, error) { return nopVAD{}, nil }

type nopVAD struct{}

func (nopVAD) Feed([]float32) []speech.VADEvent { return nil }
func (nopVAD) Reset()                           {}
func (nopVAD) Close()                           {}

// pushInbox is a UnifiedPush endpoint that decrypts what it receives, like the connector on the phone.
type pushInbox struct {
	keys *fakephone.PushKeys
	mu   sync.Mutex
	msgs []push.Message
	got  chan struct{}
}

func (p *pushInbox) ServeHTTP(w http.ResponseWriter, r *http.Request) {
	body, _ := io.ReadAll(r.Body)
	plain, err := p.keys.Decrypt(body)
	if err != nil {
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	var m push.Message
	json.Unmarshal(plain, &m)
	p.mu.Lock()
	p.msgs = append(p.msgs, m)
	p.mu.Unlock()
	w.WriteHeader(http.StatusCreated)
	select {
	case p.got <- struct{}{}:
	default:
	}
}

func (p *pushInbox) wait(t *testing.T, typ string) push.Message {
	t.Helper()
	deadline := time.After(5 * time.Second)
	for {
		p.mu.Lock()
		for _, m := range p.msgs {
			if m.Type == typ {
				p.mu.Unlock()
				return m
			}
		}
		p.mu.Unlock()
		select {
		case <-p.got:
		case <-deadline:
			t.Fatalf("no %q push received", typ)
		}
	}
}

type deviceEnv struct {
	t     *testing.T
	srv   *httptest.Server
	st    *store.Store
	token string
	inbox *pushInbox
}

func newDeviceEnv(t *testing.T) *deviceEnv {
	t.Helper()
	ctx := context.Background()
	log := slog.New(slog.NewTextHandler(io.Discard, nil))
	st, err := store.Open(filepath.Join(t.TempDir(), "test.db"))
	if err != nil {
		t.Fatal(err)
	}
	settings, err := config.NewSettingsStore(ctx, st)
	if err != nil {
		t.Fatal(err)
	}
	bus := events.NewBus()
	sender, err := push.NewSender(ctx, st, "http://claude-call.test", log)
	if err != nil {
		t.Fatal(err)
	}
	hub := devicehub.New()
	calls := call.NewManager(st, silentVoice{}, sender, hub, bus, settings, log)
	a := New(Deps{Env: &config.Env{PublicURL: "http://claude-call.test"}, Store: st, Settings: settings,
		Models: models.NewManager(t.TempDir(), bus, log), Calls: calls, Hub: hub, Push: sender, Bus: bus,
		OAuth: oauth.New(st, "http://claude-call.test", log), MCP: mcpserver.New(calls, "test", log), Log: log})
	srv := httptest.NewServer(a.Handler())
	t.Cleanup(func() {
		calls.Shutdown()
		srv.Close()
		st.Close()
	})

	keys, err := fakephone.NewPushKeys()
	if err != nil {
		t.Fatal(err)
	}
	inbox := &pushInbox{keys: keys, got: make(chan struct{}, 1)}
	pushSrv := httptest.NewServer(inbox)
	t.Cleanup(pushSrv.Close)

	code, _, err := st.CreatePairingCode(ctx, time.Minute)
	if err != nil {
		t.Fatal(err)
	}
	e := &deviceEnv{t: t, srv: srv, st: st, inbox: inbox}
	var reg struct {
		DeviceToken    string `json:"device_token"`
		VAPIDPublicKey string `json:"vapid_public_key"`
	}
	e.do("POST", "/api/v1/devices/register", map[string]string{"code": code, "name": "Pixel"}, http.StatusCreated, &reg)
	if reg.VAPIDPublicKey == "" {
		t.Fatal("no VAPID key in registration")
	}
	e.token = reg.DeviceToken
	e.do("PUT", "/api/v1/devices/me/push", map[string]string{
		"endpoint": pushSrv.URL + "/up", "p256dh": keys.P256dh(), "auth": keys.Auth()}, http.StatusOK, nil)
	return e
}

func (e *deviceEnv) do(method, path string, in any, want int, out any) {
	e.t.Helper()
	var body io.Reader
	if in != nil {
		b, _ := json.Marshal(in)
		body = bytes.NewReader(b)
	}
	req, _ := http.NewRequest(method, e.srv.URL+path, body)
	req.Header.Set("Content-Type", "application/json")
	if e.token != "" {
		req.Header.Set("Authorization", "Bearer "+e.token)
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		e.t.Fatal(err)
	}
	defer resp.Body.Close()
	b, _ := io.ReadAll(resp.Body)
	if resp.StatusCode != want {
		e.t.Fatalf("%s %s: got %d, want %d: %s", method, path, resp.StatusCode, want, b)
	}
	if out != nil {
		if err := json.Unmarshal(b, out); err != nil {
			e.t.Fatalf("%s %s: %v: %s", method, path, err, b)
		}
	}
}

func TestDeviceTestPushMarksPushOK(t *testing.T) {
	e := newDeviceEnv(t)
	var me store.Device
	e.do("GET", "/api/v1/devices/me", nil, http.StatusOK, &me)
	if me.PushStatus != "registered" {
		t.Fatalf("push status before test push = %q", me.PushStatus)
	}
	e.do("POST", "/api/v1/devices/me/test-push", nil, http.StatusOK, nil)
	if m := e.inbox.wait(t, "test"); m.ServerURL != "http://claude-call.test" {
		t.Fatalf("server_url = %q", m.ServerURL)
	}
	e.do("GET", "/api/v1/devices/me", nil, http.StatusOK, &me)
	if me.PushStatus != "ok" || me.PushLastOkAt == nil {
		t.Fatalf("push status after test push = %q", me.PushStatus)
	}
}

func TestDeviceTestCallAndCallList(t *testing.T) {
	e := newDeviceEnv(t)
	var snap call.Snapshot
	e.do("POST", "/api/v1/devices/me/test-call", nil, http.StatusOK, &snap)
	if snap.Status != call.StatusRinging || snap.Source != "test" {
		t.Fatalf("snapshot = %+v", snap)
	}
	if m := e.inbox.wait(t, "incoming_call"); m.CallID != snap.ID {
		t.Fatalf("push call_id = %q, want %q", m.CallID, snap.ID)
	}
	// A second test call while one is ringing is refused.
	e.do("POST", "/api/v1/devices/me/test-call", nil, http.StatusConflict, nil)

	var active struct {
		Call *call.Snapshot `json:"call"`
	}
	e.do("GET", "/api/v1/devices/me/calls/active", nil, http.StatusOK, &active)
	if active.Call == nil || active.Call.ID != snap.ID {
		t.Fatalf("active call = %+v", active.Call)
	}
	e.do("POST", "/api/v1/devices/me/calls/"+snap.ID+"/decline", nil, http.StatusOK, nil)

	var list struct {
		Calls []store.CallRecord `json:"calls"`
		Total int                `json:"total"`
	}
	e.do("GET", "/api/v1/devices/me/calls", nil, http.StatusOK, &list)
	if list.Total != 1 || len(list.Calls) != 1 || list.Calls[0].ID != snap.ID || list.Calls[0].EndReason != "declined" {
		t.Fatalf("call list = %+v", list)
	}
	var detail struct {
		Call       store.CallRecord       `json:"call"`
		Transcript []store.TranscriptLine `json:"transcript"`
	}
	e.do("GET", "/api/v1/devices/me/calls/"+snap.ID, nil, http.StatusOK, &detail)
	if detail.Call.ID != snap.ID || detail.Call.Status != "ended" {
		t.Fatalf("call detail = %+v", detail.Call)
	}
}

func TestDeviceSeesAllCalls(t *testing.T) {
	e := newDeviceEnv(t)
	ctx := context.Background()
	other, _, err := e.st.RegisterDevice(ctx, mustCode(t, e.st), "Anderes Handy", store.KindAndroid)
	if err != nil {
		t.Fatal(err)
	}
	rec := &store.CallRecord{ID: store.NewID(), DeviceID: other.ID, Source: "test", Reason: "x", Status: "ended",
		CreatedAt: time.Now().UTC()}
	if err := e.st.InsertCall(ctx, rec); err != nil {
		t.Fatal(err)
	}
	e.do("GET", "/api/v1/devices/me/calls/"+rec.ID, nil, http.StatusOK, nil)
	var list struct {
		Total int `json:"total"`
	}
	e.do("GET", "/api/v1/devices/me/calls", nil, http.StatusOK, &list)
	if list.Total != 1 {
		t.Fatalf("saw %d calls, want 1", list.Total)
	}
	e.token = ""
	e.do("GET", "/api/v1/devices/me/calls", nil, http.StatusUnauthorized, nil)
}

func mustCode(t *testing.T, st *store.Store) string {
	code, _, err := st.CreatePairingCode(context.Background(), time.Minute)
	if err != nil {
		t.Fatal(err)
	}
	return code
}
