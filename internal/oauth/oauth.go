// Package oauth is a small OAuth 2.1 authorization server for the MCP endpoint
// (RFC 8414 metadata, RFC 7591 dynamic client registration, PKCE S256, rotating refresh tokens).
// The user logs in and approves in the frontend (/oauth/consent).
package oauth

import (
	"context"
	"crypto/sha256"
	"crypto/subtle"
	"encoding/base64"
	"encoding/json"
	"errors"
	"log/slog"
	"net"
	"net/http"
	"net/url"
	"strings"
	"time"

	"github.com/modelcontextprotocol/go-sdk/auth"
	"github.com/modelcontextprotocol/go-sdk/oauthex"

	"github.com/johannSo/claude-call/internal/store"
)

const (
	Scope      = "claude-call"
	accessTTL  = 24 * time.Hour
	refreshTTL = 90 * 24 * time.Hour
	requestTTL = 10 * time.Minute
)

type Server struct {
	st        *store.Store
	publicURL string
	log       *slog.Logger
}

func New(st *store.Store, publicURL string, log *slog.Logger) *Server {
	return &Server{st: st, publicURL: publicURL, log: log}
}

func (s *Server) Issuer() string      { return s.publicURL }
func (s *Server) ResourceURL() string { return s.publicURL + "/mcp" }
func (s *Server) ResourceMetadataURL() string {
	return s.publicURL + "/.well-known/oauth-protected-resource/mcp"
}

// Register mounts the public OAuth endpoints.
func (s *Server) Register(mux *http.ServeMux) {
	prm := s.protectedResourceMetadata()
	mux.Handle("/.well-known/oauth-protected-resource", prm)
	mux.Handle("/.well-known/oauth-protected-resource/mcp", prm)
	mux.HandleFunc("/.well-known/oauth-authorization-server", s.handleASMetadata)
	mux.HandleFunc("/.well-known/oauth-authorization-server/mcp", s.handleASMetadata)
	mux.HandleFunc("/.well-known/openid-configuration", s.handleASMetadata)
	mux.HandleFunc("POST /oauth/register", s.handleRegister)
	mux.HandleFunc("GET /oauth/authorize", s.handleAuthorize)
	mux.HandleFunc("POST /oauth/token", s.handleToken)
	mux.HandleFunc("POST /oauth/revoke", s.handleRevoke)
}

func (s *Server) protectedResourceMetadata() http.Handler {
	return auth.ProtectedResourceMetadataHandler(&oauthex.ProtectedResourceMetadata{
		Resource:               s.ResourceURL(),
		AuthorizationServers:   []string{s.Issuer()},
		ScopesSupported:        []string{Scope},
		BearerMethodsSupported: []string{"header"},
		ResourceName:           "Claude Call",
	})
}

func (s *Server) handleASMetadata(w http.ResponseWriter, r *http.Request) {
	w.Header().Set("Access-Control-Allow-Origin", "*")
	writeJSON(w, http.StatusOK, map[string]any{
		"issuer":                                         s.Issuer(),
		"authorization_endpoint":                         s.publicURL + "/oauth/authorize",
		"token_endpoint":                                 s.publicURL + "/oauth/token",
		"registration_endpoint":                          s.publicURL + "/oauth/register",
		"revocation_endpoint":                            s.publicURL + "/oauth/revoke",
		"scopes_supported":                               []string{Scope},
		"response_types_supported":                       []string{"code"},
		"response_modes_supported":                       []string{"query"},
		"grant_types_supported":                          []string{"authorization_code", "refresh_token"},
		"token_endpoint_auth_methods_supported":          []string{"none", "client_secret_post", "client_secret_basic"},
		"code_challenge_methods_supported":               []string{"S256"},
		"authorization_response_iss_parameter_supported": true,
	})
}

func writeJSON(w http.ResponseWriter, code int, v any) {
	w.Header().Set("Content-Type", "application/json")
	w.Header().Set("Cache-Control", "no-store")
	w.WriteHeader(code)
	json.NewEncoder(w).Encode(v)
}

func oauthError(w http.ResponseWriter, code int, errCode, desc string) {
	writeJSON(w, code, map[string]string{"error": errCode, "error_description": desc})
}

// validRedirect accepts https URLs and http loopback URLs (native/CLI clients like Claude Code).
func validRedirect(raw string) bool {
	u, err := url.Parse(raw)
	if err != nil || u.Fragment != "" || u.Host == "" {
		return false
	}
	switch u.Scheme {
	case "https":
		return true
	case "http":
		h := u.Hostname()
		if h == "localhost" {
			return true
		}
		ip := net.ParseIP(h)
		return ip != nil && ip.IsLoopback()
	}
	return false
}

// redirectMatches compares redirect URIs; loopback ports may differ (RFC 8252 §7.3).
func redirectMatches(registered []string, got string) bool {
	gu, err := url.Parse(got)
	if err != nil {
		return false
	}
	for _, r := range registered {
		if r == got {
			return true
		}
		ru, err := url.Parse(r)
		if err != nil {
			continue
		}
		if ru.Scheme == "http" && gu.Scheme == "http" && ru.Hostname() == gu.Hostname() &&
			ru.Path == gu.Path && validRedirect(got) {
			return true
		}
	}
	return false
}

func (s *Server) handleRegister(w http.ResponseWriter, r *http.Request) {
	var req struct {
		RedirectURIs            []string `json:"redirect_uris"`
		ClientName              string   `json:"client_name"`
		TokenEndpointAuthMethod string   `json:"token_endpoint_auth_method"`
		GrantTypes              []string `json:"grant_types"`
		ResponseTypes           []string `json:"response_types"`
		Scope                   string   `json:"scope"`
	}
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 64<<10)).Decode(&req); err != nil {
		oauthError(w, http.StatusBadRequest, "invalid_client_metadata", "invalid JSON")
		return
	}
	if len(req.RedirectURIs) == 0 {
		oauthError(w, http.StatusBadRequest, "invalid_redirect_uri", "redirect_uris required")
		return
	}
	for _, u := range req.RedirectURIs {
		if !validRedirect(u) {
			oauthError(w, http.StatusBadRequest, "invalid_redirect_uri", "redirect URIs must be https or http loopback: "+u)
			return
		}
	}
	method := req.TokenEndpointAuthMethod
	switch method {
	case "":
		method = "none"
	case "none", "client_secret_post", "client_secret_basic":
	default:
		oauthError(w, http.StatusBadRequest, "invalid_client_metadata", "unsupported token_endpoint_auth_method")
		return
	}
	name := strings.TrimSpace(req.ClientName)
	if name == "" {
		name = "MCP-Client"
	}
	if len([]rune(name)) > 100 {
		name = string([]rune(name)[:100])
	}
	c := &store.OAuthClient{ID: "ccc_" + store.NewID(), Name: name, RedirectURIs: req.RedirectURIs,
		AuthMethod: method, CreatedAt: time.Now().UTC()}
	var secret string
	if method != "none" {
		secret = store.RandomToken("ccs_")
		c.SecretHash = store.Hash(secret)
	}
	if err := s.st.CreateOAuthClient(r.Context(), c); err != nil {
		oauthError(w, http.StatusInternalServerError, "server_error", "could not store client")
		return
	}
	s.log.Info("oauth client registered", "client", c.ID, "name", name)
	resp := map[string]any{
		"client_id":                  c.ID,
		"client_id_issued_at":        c.CreatedAt.Unix(),
		"client_name":                name,
		"redirect_uris":              c.RedirectURIs,
		"token_endpoint_auth_method": method,
		"grant_types":                []string{"authorization_code", "refresh_token"},
		"response_types":             []string{"code"},
		"scope":                      Scope,
	}
	if secret != "" {
		resp["client_secret"] = secret
		resp["client_secret_expires_at"] = 0
	}
	writeJSON(w, http.StatusCreated, resp)
}

func (s *Server) handleAuthorize(w http.ResponseWriter, r *http.Request) {
	q := r.URL.Query()
	client, err := s.st.GetOAuthClient(r.Context(), q.Get("client_id"))
	if err != nil {
		http.Error(w, "Unbekannter OAuth-Client (client_id). Bitte im MCP-Client neu verbinden.", http.StatusBadRequest)
		return
	}
	redirect := q.Get("redirect_uri")
	if redirect == "" && len(client.RedirectURIs) == 1 {
		redirect = client.RedirectURIs[0]
	}
	if !redirectMatches(client.RedirectURIs, redirect) {
		http.Error(w, "redirect_uri passt nicht zum registrierten Client.", http.StatusBadRequest)
		return
	}
	state := q.Get("state")
	fail := func(code, desc string) {
		u, _ := url.Parse(redirect)
		v := u.Query()
		v.Set("error", code)
		v.Set("error_description", desc)
		if state != "" {
			v.Set("state", state)
		}
		v.Set("iss", s.Issuer())
		u.RawQuery = v.Encode()
		http.Redirect(w, r, u.String(), http.StatusFound)
	}
	if q.Get("response_type") != "code" {
		fail("unsupported_response_type", "only response_type=code is supported")
		return
	}
	if q.Get("code_challenge") == "" || q.Get("code_challenge_method") != "S256" {
		fail("invalid_request", "PKCE with S256 is required")
		return
	}
	if res := q.Get("resource"); res != "" && strings.TrimRight(res, "/") != s.ResourceURL() && strings.TrimRight(res, "/") != s.publicURL {
		fail("invalid_target", "unknown resource")
		return
	}
	req := &store.OAuthRequest{
		ID: store.NewID(), ClientID: client.ID, RedirectURI: redirect, State: state,
		CodeChallenge: q.Get("code_challenge"), Scope: Scope, Resource: q.Get("resource"),
	}
	if err := s.st.CreateOAuthRequest(r.Context(), req, requestTTL); err != nil {
		fail("server_error", "could not store request")
		return
	}
	http.Redirect(w, r, "/oauth/consent/?request="+url.QueryEscape(req.ID), http.StatusFound)
}

// ConsentInfo is shown on the consent page.
type ConsentInfo struct {
	RequestID   string `json:"request_id"`
	ClientName  string `json:"client_name"`
	RedirectURI string `json:"redirect_uri"`
	Scope       string `json:"scope"`
}

// Consent returns what the user is asked to approve (admin session required by caller).
func (s *Server) Consent(ctx context.Context, requestID string) (*ConsentInfo, error) {
	req, err := s.st.GetOAuthRequest(ctx, requestID)
	if err != nil {
		return nil, err
	}
	c, err := s.st.GetOAuthClient(ctx, req.ClientID)
	if err != nil {
		return nil, err
	}
	return &ConsentInfo{RequestID: req.ID, ClientName: c.Name, RedirectURI: req.RedirectURI, Scope: req.Scope}, nil
}

// Decide approves or denies a pending request and returns where to send the browser.
func (s *Server) Decide(ctx context.Context, requestID string, approve bool) (string, error) {
	req, err := s.st.GetOAuthRequest(ctx, requestID)
	if err != nil {
		return "", err
	}
	u, err := url.Parse(req.RedirectURI)
	if err != nil {
		return "", err
	}
	v := u.Query()
	if approve {
		code, err := s.st.CreateGrantAndCode(ctx, req)
		if err != nil {
			return "", err
		}
		v.Set("code", code)
		s.log.Info("oauth grant approved", "client", req.ClientID)
	} else {
		s.st.DeleteOAuthRequest(ctx, req.ID)
		v.Set("error", "access_denied")
		v.Set("error_description", "Der Zugriff wurde abgelehnt.")
	}
	if req.State != "" {
		v.Set("state", req.State)
	}
	v.Set("iss", s.Issuer())
	u.RawQuery = v.Encode()
	return u.String(), nil
}

func (s *Server) authenticateClient(r *http.Request) (*store.OAuthClient, bool) {
	id, secret, hasBasic := r.BasicAuth()
	if !hasBasic {
		id = r.PostForm.Get("client_id")
		secret = r.PostForm.Get("client_secret")
	} else {
		id, _ = url.QueryUnescape(id)
		secret, _ = url.QueryUnescape(secret)
	}
	c, err := s.st.GetOAuthClient(r.Context(), id)
	if err != nil {
		return nil, false
	}
	if c.AuthMethod == "none" {
		return c, true
	}
	if secret == "" || subtle.ConstantTimeCompare([]byte(store.Hash(secret)), []byte(c.SecretHash)) != 1 {
		return nil, false
	}
	return c, true
}

func pkceOK(verifier, challenge string) bool {
	if len(verifier) < 43 || len(verifier) > 128 {
		return false
	}
	sum := sha256.Sum256([]byte(verifier))
	got := base64.RawURLEncoding.EncodeToString(sum[:])
	return subtle.ConstantTimeCompare([]byte(got), []byte(challenge)) == 1
}

func (s *Server) handleToken(w http.ResponseWriter, r *http.Request) {
	r.Body = http.MaxBytesReader(w, r.Body, 64<<10)
	if err := r.ParseForm(); err != nil {
		oauthError(w, http.StatusBadRequest, "invalid_request", "bad form")
		return
	}
	client, ok := s.authenticateClient(r)
	if !ok {
		oauthError(w, http.StatusUnauthorized, "invalid_client", "client authentication failed")
		return
	}
	ctx := r.Context()
	var grantID string
	switch r.PostForm.Get("grant_type") {
	case "authorization_code":
		code, err := s.st.ConsumeCode(ctx, r.PostForm.Get("code"))
		if err != nil || code.ClientID != client.ID {
			oauthError(w, http.StatusBadRequest, "invalid_grant", "invalid or expired code")
			return
		}
		if ru := r.PostForm.Get("redirect_uri"); ru != "" && ru != code.RedirectURI {
			oauthError(w, http.StatusBadRequest, "invalid_grant", "redirect_uri mismatch")
			return
		}
		if !pkceOK(r.PostForm.Get("code_verifier"), code.CodeChallenge) {
			oauthError(w, http.StatusBadRequest, "invalid_grant", "PKCE verification failed")
			return
		}
		grantID = code.GrantID
	case "refresh_token":
		rt := r.PostForm.Get("refresh_token")
		ti, err := s.st.LookupToken(ctx, rt, "refresh")
		if err != nil || ti.ClientID != client.ID {
			oauthError(w, http.StatusBadRequest, "invalid_grant", "invalid refresh token")
			return
		}
		s.st.DeleteToken(ctx, rt) // rotation
		grantID = ti.GrantID
	default:
		oauthError(w, http.StatusBadRequest, "unsupported_grant_type", "unsupported grant_type")
		return
	}
	access, refresh, err := s.st.IssueTokens(ctx, grantID, accessTTL, refreshTTL)
	if err != nil {
		oauthError(w, http.StatusInternalServerError, "server_error", "could not issue tokens")
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"access_token":  access,
		"token_type":    "Bearer",
		"expires_in":    int(accessTTL.Seconds()),
		"refresh_token": refresh,
		"scope":         Scope,
	})
}

func (s *Server) handleRevoke(w http.ResponseWriter, r *http.Request) {
	if err := r.ParseForm(); err != nil {
		oauthError(w, http.StatusBadRequest, "invalid_request", "bad form")
		return
	}
	if _, ok := s.authenticateClient(r); !ok {
		oauthError(w, http.StatusUnauthorized, "invalid_client", "client authentication failed")
		return
	}
	s.st.DeleteToken(r.Context(), r.PostForm.Get("token"))
	w.WriteHeader(http.StatusOK)
}

// Verifier validates bearer tokens on /mcp: OAuth access tokens and static API tokens.
func (s *Server) Verifier() auth.TokenVerifier {
	return func(ctx context.Context, token string, _ *http.Request) (*auth.TokenInfo, error) {
		switch {
		case strings.HasPrefix(token, "cca_"):
			ti, err := s.st.LookupToken(ctx, token, "access")
			if err != nil {
				return nil, errors.Join(auth.ErrInvalidToken, err)
			}
			s.st.TouchGrant(ctx, ti.GrantID)
			name := ti.ClientID
			if c, err := s.st.GetOAuthClient(ctx, ti.ClientID); err == nil {
				name = c.Name
			}
			return &auth.TokenInfo{Scopes: []string{Scope}, Expiration: ti.ExpiresAt, UserID: "admin",
				Extra: map[string]any{"client_name": name}}, nil
		case strings.HasPrefix(token, "cct_"):
			name, ok := s.st.CheckAPIToken(ctx, token)
			if !ok {
				return nil, auth.ErrInvalidToken
			}
			return &auth.TokenInfo{Scopes: []string{Scope}, Expiration: time.Now().Add(time.Hour), UserID: "admin",
				Extra: map[string]any{"client_name": name}}, nil
		}
		return nil, auth.ErrInvalidToken
	}
}
