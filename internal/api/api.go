// Package api wires all HTTP endpoints: REST for the frontend and the app, SSE, the audio WebSocket,
// OAuth, MCP and the static frontend.
package api

import (
	"crypto/sha256"
	"crypto/subtle"
	"encoding/json"
	"io/fs"
	"log/slog"
	"net/http"
	"strings"
	"sync"
	"time"

	"github.com/modelcontextprotocol/go-sdk/auth"
	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/johannSo/claude-call/internal/call"
	"github.com/johannSo/claude-call/internal/config"
	"github.com/johannSo/claude-call/internal/devicehub"
	"github.com/johannSo/claude-call/internal/events"
	"github.com/johannSo/claude-call/internal/mcpserver"
	"github.com/johannSo/claude-call/internal/models"
	"github.com/johannSo/claude-call/internal/oauth"
	"github.com/johannSo/claude-call/internal/push"
	"github.com/johannSo/claude-call/internal/store"
	"github.com/johannSo/claude-call/internal/voice"
)

const sessionCookie = "claude_call_session"

type Deps struct {
	Env      *config.Env
	Store    *store.Store
	Settings *config.SettingsStore
	Models   *models.Manager
	Voice    *voice.Engine
	Calls    *call.Manager
	Hub      *devicehub.Hub
	Push     *push.Sender
	Bus      *events.Bus
	OAuth    *oauth.Server
	MCP      *mcpserver.Server
	Web      fs.FS // static frontend build (may be nil)
	Log      *slog.Logger
	Version  string
}

type API struct {
	Deps
	limiter *loginLimiter
}

func New(d Deps) *API {
	return &API{Deps: d, limiter: &loginLimiter{fails: map[string][]time.Time{}}}
}

// Handler returns the root HTTP handler.
func (a *API) Handler() http.Handler {
	mux := http.NewServeMux()

	// --- OAuth + MCP ---
	a.OAuth.Register(mux)
	mcpHandler := mcp.NewStreamableHTTPHandler(func(*http.Request) *mcp.Server { return a.MCP.MCP() }, nil)
	protected := auth.RequireBearerToken(a.OAuth.Verifier(), &auth.RequireBearerTokenOptions{
		ResourceMetadataURL: a.OAuth.ResourceMetadataURL(),
	})(mcpHandler)
	mux.Handle("/mcp", protected)
	mux.Handle("/mcp/", protected)

	// --- public ---
	mux.HandleFunc("GET /api/v1/health", func(w http.ResponseWriter, r *http.Request) {
		writeJSON(w, http.StatusOK, map[string]any{"ok": true, "version": a.Version})
	})
	mux.HandleFunc("POST /api/v1/auth/login", a.handleLogin)
	mux.HandleFunc("POST /api/v1/auth/logout", a.handleLogout)
	mux.HandleFunc("GET /api/v1/auth/session", a.handleSession)

	// --- admin (frontend) ---
	admin := func(pattern string, h http.HandlerFunc) { mux.Handle(pattern, a.requireAdmin(h)) }
	admin("GET /api/v1/status", a.handleStatus)
	admin("GET /api/v1/events", a.handleEvents)
	admin("GET /api/v1/settings", a.handleGetSettings)
	admin("PUT /api/v1/settings", a.handlePutSettings)
	admin("POST /api/v1/pairing", a.handleCreatePairing)
	admin("GET /api/v1/devices", a.handleListDevices)
	admin("PATCH /api/v1/devices/{id}", a.handleRenameDevice)
	admin("DELETE /api/v1/devices/{id}", a.handleDeleteDevice)
	admin("POST /api/v1/devices/{id}/test-call", a.handleTestCall)
	admin("POST /api/v1/devices/{id}/test-push", a.handleTestPush)
	admin("GET /api/v1/calls", a.handleListCalls)
	admin("GET /api/v1/calls/active", a.handleActiveCalls)
	admin("GET /api/v1/calls/{id}", a.handleGetCall)
	admin("DELETE /api/v1/calls/{id}", a.handleDeleteCall)
	admin("POST /api/v1/calls/{id}/hangup", a.handleAdminHangup)
	admin("GET /api/v1/models", a.handleListModels)
	admin("POST /api/v1/models/{id}/download", a.handleDownloadModel)
	admin("DELETE /api/v1/models/{id}", a.handleDeleteModel)
	admin("POST /api/v1/tts/preview", a.handleTTSPreview)
	admin("GET /api/v1/mcp-tokens", a.handleListAPITokens)
	admin("POST /api/v1/mcp-tokens", a.handleCreateAPIToken)
	admin("DELETE /api/v1/mcp-tokens/{id}", a.handleDeleteAPIToken)
	admin("GET /api/v1/oauth/grants", a.handleListGrants)
	admin("DELETE /api/v1/oauth/grants/{id}", a.handleRevokeGrant)
	admin("GET /api/v1/oauth/requests/{id}", a.handleConsentInfo)
	admin("POST /api/v1/oauth/requests/{id}/approve", a.handleConsentDecide(true))
	admin("POST /api/v1/oauth/requests/{id}/deny", a.handleConsentDecide(false))

	// --- device (Android app) ---
	mux.HandleFunc("POST /api/v1/devices/register", a.handleRegisterDevice)
	dev := func(pattern string, h deviceHandler) { mux.Handle(pattern, a.requireDevice(h)) }
	dev("GET /api/v1/devices/me", a.handleDeviceMe)
	dev("PUT /api/v1/devices/me/push", a.handleDevicePush)
	dev("DELETE /api/v1/devices/me", a.handleDeviceUnpair)
	dev("GET /api/v1/push/vapid-key", a.handleVAPIDKey)
	dev("POST /api/v1/devices/me/test-push", a.handleDeviceTestPush)
	dev("POST /api/v1/devices/me/test-call", a.handleDeviceTestCall)
	dev("GET /api/v1/devices/me/calls", a.handleDeviceListCalls)
	dev("GET /api/v1/devices/me/calls/active", a.handleDeviceActiveCall)
	dev("GET /api/v1/devices/me/calls/{id}", a.handleDeviceGetCall)
	dev("POST /api/v1/devices/me/calls/{id}/accept", a.handleDeviceAccept)
	dev("POST /api/v1/devices/me/calls/{id}/decline", a.handleDeviceDecline)
	dev("POST /api/v1/devices/me/calls/{id}/hangup", a.handleDeviceHangup)
	dev("GET /api/v1/devices/me/calls/{id}/audio", a.handleAudio)
	mux.Handle("GET /api/v1/devices/me/events", requireHeaderToken(a.requireDevice(a.handleDeviceEvents)))

	// --- frontend ---
	mux.Handle("/", a.staticHandler())

	return a.logRequests(securityHeaders(mux))
}

// --- helpers ---

func writeJSON(w http.ResponseWriter, code int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(code)
	json.NewEncoder(w).Encode(v)
}

func writeErr(w http.ResponseWriter, code int, msg string) {
	writeJSON(w, code, map[string]string{"error": msg})
}

func readJSON(w http.ResponseWriter, r *http.Request, v any) bool {
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1<<20)).Decode(v); err != nil {
		writeErr(w, http.StatusBadRequest, "Ungültiges JSON: "+err.Error())
		return false
	}
	return true
}

func securityHeaders(h http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		w.Header().Set("X-Content-Type-Options", "nosniff")
		w.Header().Set("Referrer-Policy", "no-referrer")
		if !strings.HasPrefix(r.URL.Path, "/mcp") && !strings.HasPrefix(r.URL.Path, "/.well-known") {
			w.Header().Set("X-Frame-Options", "DENY")
		}
		h.ServeHTTP(w, r)
	})
}

type statusRecorder struct {
	http.ResponseWriter
	code int
}

func (s *statusRecorder) WriteHeader(c int) { s.code = c; s.ResponseWriter.WriteHeader(c) }
func (s *statusRecorder) Flush() {
	if f, ok := s.ResponseWriter.(http.Flusher); ok {
		f.Flush()
	}
}
func (s *statusRecorder) Unwrap() http.ResponseWriter { return s.ResponseWriter }

func (a *API) logRequests(h http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		start := time.Now()
		rec := &statusRecorder{ResponseWriter: w, code: 200}
		h.ServeHTTP(rec, r)
		if strings.HasPrefix(r.URL.Path, "/api/") || strings.HasPrefix(r.URL.Path, "/mcp") || strings.HasPrefix(r.URL.Path, "/oauth") {
			a.Log.Debug("http", "method", r.Method, "path", r.URL.Path, "status", rec.code, "ms", time.Since(start).Milliseconds())
		}
	})
}

// --- admin auth ---

type loginLimiter struct {
	mu    sync.Mutex
	fails map[string][]time.Time
}

func (l *loginLimiter) blocked(ip string) bool {
	l.mu.Lock()
	defer l.mu.Unlock()
	var recent []time.Time
	for _, t := range l.fails[ip] {
		if time.Since(t) < 15*time.Minute {
			recent = append(recent, t)
		}
	}
	l.fails[ip] = recent
	return len(recent) >= 10
}

func (l *loginLimiter) fail(ip string) {
	l.mu.Lock()
	l.fails[ip] = append(l.fails[ip], time.Now())
	l.mu.Unlock()
}

func clientIP(r *http.Request) string {
	if i := strings.LastIndex(r.RemoteAddr, ":"); i > 0 {
		return r.RemoteAddr[:i]
	}
	return r.RemoteAddr
}

func (a *API) handleLogin(w http.ResponseWriter, r *http.Request) {
	ip := clientIP(r)
	if a.limiter.blocked(ip) {
		writeErr(w, http.StatusTooManyRequests, "Zu viele Fehlversuche. Bitte 15 Minuten warten.")
		return
	}
	var req struct {
		Password string `json:"password"`
	}
	if !readJSON(w, r, &req) {
		return
	}
	want := sha256.Sum256([]byte(a.Env.AdminPassword))
	got := sha256.Sum256([]byte(req.Password))
	if subtle.ConstantTimeCompare(want[:], got[:]) != 1 {
		a.limiter.fail(ip)
		time.Sleep(400 * time.Millisecond)
		writeErr(w, http.StatusUnauthorized, "Falsches Passwort")
		return
	}
	const ttl = 30 * 24 * time.Hour
	tok, err := a.Store.CreateSession(r.Context(), ttl)
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	http.SetCookie(w, &http.Cookie{Name: sessionCookie, Value: tok, Path: "/", HttpOnly: true,
		Secure: a.Env.SecureCookies, SameSite: http.SameSiteLaxMode, MaxAge: int(ttl.Seconds())})
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

func (a *API) handleLogout(w http.ResponseWriter, r *http.Request) {
	if c, err := r.Cookie(sessionCookie); err == nil {
		a.Store.DeleteSession(r.Context(), c.Value)
	}
	http.SetCookie(w, &http.Cookie{Name: sessionCookie, Value: "", Path: "/", MaxAge: -1, HttpOnly: true})
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

func (a *API) isAdmin(r *http.Request) bool {
	c, err := r.Cookie(sessionCookie)
	return err == nil && a.Store.ValidSession(r.Context(), c.Value)
}

func (a *API) handleSession(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, http.StatusOK, map[string]bool{"authenticated": a.isAdmin(r)})
}

// requireAdmin checks the session cookie. State-changing requests must also carry
// X-Requested-With (a simple CSRF guard; cross-site forms cannot set custom headers).
func (a *API) requireAdmin(h http.HandlerFunc) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if !a.isAdmin(r) {
			writeErr(w, http.StatusUnauthorized, "Nicht angemeldet")
			return
		}
		if r.Method != http.MethodGet && r.Method != http.MethodHead && r.Header.Get("X-Requested-With") != "claude-call" {
			writeErr(w, http.StatusForbidden, "CSRF-Schutz: Header fehlt")
			return
		}
		h(w, r)
	})
}

// --- device auth ---

type deviceHandler func(w http.ResponseWriter, r *http.Request, d *store.Device)

func bearer(r *http.Request) string {
	h := r.Header.Get("Authorization")
	if len(h) > 7 && strings.EqualFold(h[:7], "bearer ") {
		return strings.TrimSpace(h[7:])
	}
	return ""
}

func (a *API) requireDevice(h deviceHandler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		tok := bearer(r)
		if tok == "" {
			// Browsers/OkHttp can't always set headers on WebSockets; allow ?token= there.
			tok = r.URL.Query().Get("token")
		}
		d, err := a.Store.DeviceByToken(r.Context(), tok)
		if tok == "" || err != nil {
			writeErr(w, http.StatusUnauthorized, "Gerät nicht gekoppelt")
			return
		}
		h(w, r, d)
	})
}

// --- static frontend ---

func (a *API) staticHandler() http.Handler {
	if a.Web == nil {
		return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
			http.Error(w, "Frontend not built", http.StatusNotFound)
		})
	}
	files := http.FileServerFS(a.Web)
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		p := strings.TrimPrefix(r.URL.Path, "/")
		if p != "" {
			if _, err := fs.Stat(a.Web, p); err != nil {
				// Next.js static export with trailingSlash: /devices → devices/index.html
				if _, err := fs.Stat(a.Web, strings.TrimSuffix(p, "/")+"/index.html"); err != nil {
					w.WriteHeader(http.StatusNotFound)
					if b, err := fs.ReadFile(a.Web, "404.html"); err == nil {
						w.Header().Set("Content-Type", "text/html; charset=utf-8")
						w.Write(b)
						return
					}
					return
				}
			}
		}
		if strings.HasPrefix(p, "_next/static/") {
			w.Header().Set("Cache-Control", "public, max-age=31536000, immutable")
		} else {
			w.Header().Set("Cache-Control", "no-cache")
		}
		files.ServeHTTP(w, r)
	})
}
