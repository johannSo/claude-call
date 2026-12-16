// Package e2e runs the whole server in-process with a simulated phone and a real MCP client
// that authenticates via OAuth (dynamic registration + PKCE + consent), like Claude Code does.
//
// Needs real models: CLAUDE_CALL_TEST_MODELS=/path/to/models go test ./internal/e2e -v
package e2e

import (
	"bytes"
	"context"
	"encoding/json"
	"fmt"
	"io"
	"log/slog"
	"net"
	"net/http"
	"net/http/cookiejar"
	"net/url"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/modelcontextprotocol/go-sdk/auth"
	"github.com/modelcontextprotocol/go-sdk/mcp"
	"github.com/modelcontextprotocol/go-sdk/oauthex"

	"github.com/johannSo/claude-call/internal/app"
	"github.com/johannSo/claude-call/internal/audio"
	"github.com/johannSo/claude-call/internal/config"
	"github.com/johannSo/claude-call/internal/fakephone"
	"github.com/johannSo/claude-call/internal/speech"
)

const password = "test-password-123"

type env struct {
	t      *testing.T
	url    string
	app    *app.App
	admin  *http.Client
	models string
}

func setup(t *testing.T) *env {
	models := os.Getenv("CLAUDE_CALL_TEST_MODELS")
	if models == "" {
		t.Skip("CLAUDE_CALL_TEST_MODELS not set")
	}
	ln, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	base := "http://" + ln.Addr().String()
	cfg := &config.Env{Addr: ln.Addr().String(), PublicURL: base, DataDir: t.TempDir(), ModelsDir: models,
		AdminPassword: password, AutoDownload: false}
	level := slog.LevelInfo
	if os.Getenv("CLAUDE_CALL_TEST_DEBUG") != "" {
		level = slog.LevelDebug
	}
	log := slog.New(slog.NewTextHandler(testWriter{t}, &slog.HandlerOptions{Level: level}))
	ctx, cancel := context.WithCancel(context.Background())
	a, err := app.New(ctx, cfg, nil, "test", log)
	if err != nil {
		t.Fatal(err)
	}
	a.Background(ctx)
	srv := &http.Server{Handler: a.Handler()}
	go srv.Serve(ln)
	t.Cleanup(func() {
		cancel()
		srv.Close()
		a.Close()
	})
	if err := a.Voice.Ready(); err != nil {
		t.Fatalf("voice not ready: %v (%+v)", err, a.Voice.Status())
	}
	jar, _ := cookiejar.New(nil)
	e := &env{t: t, url: base, app: a, admin: &http.Client{Jar: jar}, models: models}
	e.do("POST", "/api/v1/auth/login", map[string]string{"password": password}, nil)
	return e
}

type testWriter struct{ t *testing.T }

func (w testWriter) Write(p []byte) (int, error) {
	w.t.Log(strings.TrimRight(string(p), "\n"))
	return len(p), nil
}

// do performs an admin API request.
func (e *env) do(method, path string, in, out any) {
	e.t.Helper()
	var body io.Reader
	if in != nil {
		b, _ := json.Marshal(in)
		body = bytes.NewReader(b)
	}
	req, _ := http.NewRequest(method, e.url+path, body)
	req.Header.Set("Content-Type", "application/json")
	req.Header.Set("X-Requested-With", "claude-call")
	resp, err := e.admin.Do(req)
	if err != nil {
		e.t.Fatal(err)
	}
	defer resp.Body.Close()
	b, _ := io.ReadAll(resp.Body)
	if resp.StatusCode/100 != 2 {
		e.t.Fatalf("%s %s: %s %s", method, path, resp.Status, b)
	}
	if out != nil {
		if err := json.Unmarshal(b, out); err != nil {
			e.t.Fatalf("decode %s: %v (%s)", path, err, b)
		}
	}
}

func (e *env) userVoice() speech.TTS {
	// Different speaker than the assistant would be nicer; Thorsten is what we have locally.
	v, err := speech.NewSherpaPiperTTS(filepath.Join(e.models, "vits-piper-de_DE-thorsten-medium"), "user", 0)
	if err != nil {
		e.t.Fatal(err)
	}
	e.t.Cleanup(v.Close)
	return v
}

func (e *env) pairPhone(script []string) *fakephone.Phone {
	var pr struct {
		Code      string `json:"code"`
		QRPayload string `json:"qr_payload"`
	}
	e.do("POST", "/api/v1/pairing", map[string]any{}, &pr)
	if !strings.HasPrefix(pr.QRPayload, "claudecall://pair?") {
		e.t.Fatalf("qr payload %q", pr.QRPayload)
	}
	ctx := context.Background()
	p, err := fakephone.Pair(ctx, e.url, pr.Code, "Testhandy")
	if err != nil {
		e.t.Fatal(err)
	}
	p.Voice = e.userVoice()
	p.Script = script
	p.Logf = func(f string, a ...any) { e.t.Logf("[phone] "+f, a...) }
	if err := p.ListenPush(ctx, "127.0.0.1:0"); err != nil {
		e.t.Fatal(err)
	}
	e.t.Cleanup(p.Close)
	// A pairing code works only once.
	if _, err := fakephone.Pair(ctx, e.url, pr.Code, "again"); err == nil {
		e.t.Fatal("pairing code was accepted twice")
	}
	return p
}

// oauthClient returns an MCP client session authenticated through the full OAuth flow.
func (e *env) oauthClient(ctx context.Context) *mcp.ClientSession {
	e.t.Helper()
	redirect := "http://localhost:53682/callback"
	// The "browser": the logged-in admin follows the authorize redirect to the consent page and approves.
	fetcher := func(ctx context.Context, args *auth.AuthorizationArgs) (*auth.AuthorizationResult, error) {
		noFollow := &http.Client{Jar: e.admin.Jar, CheckRedirect: func(*http.Request, []*http.Request) error { return http.ErrUseLastResponse }}
		resp, err := noFollow.Get(args.URL)
		if err != nil {
			return nil, err
		}
		resp.Body.Close()
		loc, err := url.Parse(resp.Header.Get("Location"))
		if err != nil || !strings.HasPrefix(loc.Path, "/oauth/consent") {
			return nil, fmt.Errorf("authorize did not redirect to consent: %s %v", resp.Status, resp.Header.Get("Location"))
		}
		reqID := loc.Query().Get("request")
		var info struct {
			ClientName string `json:"client_name"`
		}
		e.do("GET", "/api/v1/oauth/requests/"+reqID, nil, &info)
		e.t.Logf("consent screen for client %q", info.ClientName)
		var dec struct {
			RedirectTo string `json:"redirect_to"`
		}
		e.do("POST", "/api/v1/oauth/requests/"+reqID+"/approve", map[string]any{}, &dec)
		u, _ := url.Parse(dec.RedirectTo)
		if !strings.HasPrefix(dec.RedirectTo, redirect) {
			return nil, fmt.Errorf("unexpected redirect %s", dec.RedirectTo)
		}
		return &auth.AuthorizationResult{Code: u.Query().Get("code"), State: u.Query().Get("state"), Iss: u.Query().Get("iss")}, nil
	}
	h, err := auth.NewAuthorizationCodeHandler(&auth.AuthorizationCodeHandlerConfig{
		DynamicClientRegistrationConfig: &auth.DynamicClientRegistrationConfig{
			Metadata: &oauthex.ClientRegistrationMetadata{RedirectURIs: []string{redirect}, ClientName: "Claude Code (test)",
				TokenEndpointAuthMethod: "none", GrantTypes: []string{"authorization_code", "refresh_token"}},
		},
		RedirectURL:              redirect,
		AuthorizationCodeFetcher: fetcher,
		RequestRefreshToken:      true,
	})
	if err != nil {
		e.t.Fatal(err)
	}
	client := mcp.NewClient(&mcp.Implementation{Name: "e2e", Version: "1"}, nil)
	sess, err := client.Connect(ctx, &mcp.StreamableClientTransport{Endpoint: e.url + "/mcp", OAuthHandler: h}, nil)
	if err != nil {
		e.t.Fatalf("mcp connect with oauth: %v", err)
	}
	e.t.Cleanup(func() { sess.Close() })
	return sess
}

func callTool(t *testing.T, ctx context.Context, s *mcp.ClientSession, name string, args map[string]any) map[string]any {
	t.Helper()
	start := time.Now()
	res, err := s.CallTool(ctx, &mcp.CallToolParams{Name: name, Arguments: args})
	if err != nil {
		t.Fatalf("%s: %v", name, err)
	}
	if res.IsError {
		b, _ := json.Marshal(res.Content)
		t.Fatalf("%s returned error: %s", name, b)
	}
	b, _ := json.Marshal(res.StructuredContent)
	var out map[string]any
	json.Unmarshal(b, &out)
	t.Logf("⏱  %s took %v → %s", name, time.Since(start).Round(time.Millisecond), b)
	return out
}

func contains(s, sub string) bool {
	return strings.Contains(strings.ToLower(s), strings.ToLower(sub))
}

func TestConversationOverMCPWithOAuth(t *testing.T) {
	e := setup(t)
	phone := e.pairPhone([]string{
		"Ja, das passt. Mach bitte mit dem Deployment weiter.",
		"Nein danke, das war alles.",
	})
	ctx, cancel := context.WithTimeout(context.Background(), 3*time.Minute)
	defer cancel()
	sess := e.oauthClient(ctx)

	tools, err := sess.ListTools(ctx, nil)
	if err != nil {
		t.Fatal(err)
	}
	if len(tools.Tools) != 3 {
		t.Fatalf("want 3 tools, got %d", len(tools.Tools))
	}

	r := callTool(t, ctx, sess, "call_user", map[string]any{
		"reason":  "Frage zum Deployment",
		"opening": "Hallo! Die Tests sind grün. Soll ich das Deployment jetzt starten?",
	})
	if r["status"] != "answered" || !contains(fmt.Sprint(r["user_said"]), "deployment") {
		t.Fatalf("call_user: %v", r)
	}
	callID := r["call_id"].(string)

	r = callTool(t, ctx, sess, "say", map[string]any{"call_id": callID,
		"text": "Alles klar, ich starte das Deployment. Brauchst du sonst noch etwas?"})
	if r["status"] != "ok" || !contains(fmt.Sprint(r["user_said"]), "alles") {
		t.Fatalf("say: %v", r)
	}

	r = callTool(t, ctx, sess, "hang_up", map[string]any{"call_id": callID, "closing": "Okay, bis später!"})
	if r["status"] != "ended" {
		t.Fatalf("hang_up: %v", r)
	}
	reason, err := phone.WaitCallEnd(ctx)
	if err != nil || reason != "assistant_hung_up" {
		t.Fatalf("phone end reason %q %v", reason, err)
	}

	// The phone really heard the assistant: transcribe what it received.
	got := phone.ReceivedAudio()
	if len(got) < 48000*3 {
		t.Fatalf("phone received only %d samples", len(got))
	}
	text, err := e.app.Voice.Transcribe(ctx, audio.Resample(got, 48000, 16000), 16000)
	if err != nil {
		t.Fatal(err)
	}
	t.Logf("what the phone heard (STT of received audio): %q", text)
	for _, w := range []string{"tests", "deployment", "später"} {
		if !contains(text, w) {
			t.Errorf("phone audio is missing %q", w)
		}
	}

	// Transcript is stored and visible in the admin API.
	var detail struct {
		Call struct {
			Status     string `json:"status"`
			EndReason  string `json:"end_reason"`
			ClientName string `json:"client_name"`
			Agent      string `json:"agent"`
			AgentName  string `json:"agent_name"`
		} `json:"call"`
		Transcript []struct{ Role, Text string } `json:"transcript"`
	}
	e.do("GET", "/api/v1/calls/"+callID, nil, &detail)
	if detail.Call.Status != "ended" || len(detail.Transcript) != 5 {
		t.Fatalf("call detail: %+v", detail)
	}
	if detail.Call.ClientName != "Claude Code (test)" {
		t.Errorf("client name %q", detail.Call.ClientName)
	}
	if detail.Call.Agent != "claude" || detail.Call.AgentName != "Claude" {
		t.Errorf("agent %q %q", detail.Call.Agent, detail.Call.AgentName)
	}
	for _, l := range detail.Transcript {
		t.Logf("transcript  %-9s %s", l.Role+":", l.Text)
	}

	// Push messages were encrypted Web Push and decrypted by the phone.
	if p := phone.Pushes(); len(p) == 0 || p[0]["type"] != "incoming_call" {
		t.Fatalf("pushes: %v", p)
	}

	// The OAuth grant shows up and can be revoked; afterwards the token is useless.
	var grants []struct {
		ID         string `json:"id"`
		ClientName string `json:"client_name"`
		Agent      string `json:"agent"`
	}
	e.do("GET", "/api/v1/oauth/grants", nil, &grants)
	if len(grants) != 1 || grants[0].Agent != "claude" {
		t.Fatalf("grants: %v", grants)
	}
	e.do("DELETE", "/api/v1/oauth/grants/"+grants[0].ID, nil, nil)
}

func TestDeclinedAndNoAnswer(t *testing.T) {
	e := setup(t)
	phone := e.pairPhone(nil)
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()

	// Static bearer token instead of OAuth.
	var tok struct {
		Secret string `json:"secret"`
	}
	e.do("POST", "/api/v1/mcp-tokens", map[string]string{"name": "ci"}, &tok)
	hc := &http.Client{Transport: bearerRT{tok.Secret}}
	client := mcp.NewClient(&mcp.Implementation{Name: "codex-mcp-client", Version: "1"}, nil)
	sess, err := client.Connect(ctx, &mcp.StreamableClientTransport{Endpoint: e.url + "/mcp", HTTPClient: hc}, nil)
	if err != nil {
		t.Fatal(err)
	}
	defer sess.Close()

	phone.Decline = true
	r := callTool(t, ctx, sess, "call_user", map[string]any{"reason": "Test", "opening": "Hallo"})
	if r["status"] != "declined" {
		t.Fatalf("want declined: %v", r)
	}
	// The token is called "ci", but the handshake says who is calling.
	if p := phone.Pushes(); p[0]["agent"] != "codex" || p[0]["agent_name"] != "Codex" {
		t.Errorf("incoming_call does not name Codex: %v", p[0])
	}

	// No answer: shorten ring timeout.
	s := e.app.Settings.Get()
	s.Call.RingTimeoutSec = 10
	if err := e.app.Settings.Put(ctx, s); err != nil {
		t.Fatal(err)
	}
	phone.Decline = false
	phone.IgnoreCalls = true
	r = callTool(t, ctx, sess, "call_user", map[string]any{"reason": "Test", "opening": "Hallo"})
	if r["status"] != "no_answer" {
		t.Fatalf("want no_answer: %v", r)
	}
	// The phone was told to stop ringing.
	deadline := time.Now().Add(5 * time.Second)
	for time.Now().Before(deadline) {
		ps := phone.Pushes()
		if ps[len(ps)-1]["type"] == "cancel_call" {
			return
		}
		time.Sleep(100 * time.Millisecond)
	}
	t.Fatal("no cancel_call push after no_answer")
}

func TestUnauthenticatedMCPGetsOAuthChallenge(t *testing.T) {
	e := setup(t)
	resp, err := http.Post(e.url+"/mcp", "application/json", strings.NewReader(`{}`))
	if err != nil {
		t.Fatal(err)
	}
	resp.Body.Close()
	if resp.StatusCode != 401 || !strings.Contains(resp.Header.Get("WWW-Authenticate"), "resource_metadata=") {
		t.Fatalf("got %s %q", resp.Status, resp.Header.Get("WWW-Authenticate"))
	}
	for _, p := range []string{"/.well-known/oauth-protected-resource/mcp", "/.well-known/oauth-authorization-server"} {
		r, err := http.Get(e.url + p)
		if err != nil || r.StatusCode != 200 {
			t.Fatalf("%s: %v %v", p, err, r.Status)
		}
		r.Body.Close()
	}
	// Admin API refuses without session.
	r, _ := http.Get(e.url + "/api/v1/status")
	if r.StatusCode != 401 {
		t.Fatalf("status without login: %s", r.Status)
	}
}

func TestEchoBotTestCall(t *testing.T) {
	e := setup(t)
	phone := e.pairPhone([]string{"Eins zwei drei, das ist ein Test.", "Bitte auflegen."})
	var devs []struct{ ID string }
	e.do("GET", "/api/v1/devices", nil, &devs)
	e.do("POST", "/api/v1/devices/"+devs[0].ID+"/test-call", map[string]any{}, nil)
	ctx, cancel := context.WithTimeout(context.Background(), 2*time.Minute)
	defer cancel()
	reason, err := phone.WaitCallEnd(ctx)
	if err != nil || reason != "assistant_hung_up" {
		t.Fatalf("end %q %v", reason, err)
	}
	tr := strings.Join(phone.Transcript(), "\n")
	if !contains(tr, "Du hast gesagt") || !contains(tr, "test") {
		t.Fatalf("transcript:\n%s", tr)
	}
}

type bearerRT struct{ tok string }

func (b bearerRT) RoundTrip(r *http.Request) (*http.Response, error) {
	r = r.Clone(r.Context())
	r.Header.Set("Authorization", "Bearer "+b.tok)
	return http.DefaultTransport.RoundTrip(r)
}
