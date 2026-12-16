package store

import (
	"context"
	"database/sql"
	"encoding/json"
	"errors"
	"time"

	"github.com/johannSo/claude-call/internal/agent"
)

// --- static API tokens for /mcp ---

type APIToken struct {
	ID         string     `json:"id"`
	Name       string     `json:"name"`
	CreatedAt  time.Time  `json:"created_at"`
	LastUsedAt *time.Time `json:"last_used_at"`
}

func (s *Store) CreateAPIToken(ctx context.Context, name string) (*APIToken, string, error) {
	tok := RandomToken("cct_")
	t := &APIToken{ID: NewID(), Name: name, CreatedAt: time.Now().UTC()}
	_, err := s.DB.ExecContext(ctx, `INSERT INTO api_tokens (id, name, token_hash, created_at) VALUES (?, ?, ?, ?)`,
		t.ID, name, Hash(tok), t.CreatedAt.Unix())
	return t, tok, err
}

func (s *Store) ListAPITokens(ctx context.Context) ([]APIToken, error) {
	rows, err := s.DB.QueryContext(ctx, `SELECT id, name, created_at, last_used_at FROM api_tokens ORDER BY created_at DESC`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []APIToken{}
	for rows.Next() {
		var t APIToken
		var c int64
		var u sql.NullInt64
		if err := rows.Scan(&t.ID, &t.Name, &c, &u); err != nil {
			return nil, err
		}
		t.CreatedAt = time.Unix(c, 0).UTC()
		t.LastUsedAt = ts(u)
		out = append(out, t)
	}
	return out, rows.Err()
}

func (s *Store) DeleteAPIToken(ctx context.Context, id string) error {
	res, err := s.DB.ExecContext(ctx, `DELETE FROM api_tokens WHERE id = ?`, id)
	if err != nil {
		return err
	}
	if n, _ := res.RowsAffected(); n == 0 {
		return ErrNotFound
	}
	return nil
}

// CheckAPIToken returns the token's name if valid.
func (s *Store) CheckAPIToken(ctx context.Context, tok string) (string, bool) {
	var id, name string
	err := s.DB.QueryRowContext(ctx, `SELECT id, name FROM api_tokens WHERE token_hash = ?`, Hash(tok)).Scan(&id, &name)
	if err != nil {
		return "", false
	}
	s.DB.ExecContext(ctx, `UPDATE api_tokens SET last_used_at = ? WHERE id = ?`, now(), id)
	return name, true
}

// --- OAuth ---

type OAuthClient struct {
	ID           string    `json:"client_id"`
	SecretHash   string    `json:"-"`
	Name         string    `json:"client_name"`
	RedirectURIs []string  `json:"redirect_uris"`
	AuthMethod   string    `json:"token_endpoint_auth_method"`
	CreatedAt    time.Time `json:"created_at"`
}

func (s *Store) CreateOAuthClient(ctx context.Context, c *OAuthClient) error {
	uris, _ := json.Marshal(c.RedirectURIs)
	_, err := s.DB.ExecContext(ctx, `INSERT INTO oauth_clients (id, secret_hash, name, redirect_uris, auth_method, created_at)
		VALUES (?, ?, ?, ?, ?, ?)`, c.ID, nullStr(c.SecretHash), c.Name, string(uris), c.AuthMethod, c.CreatedAt.Unix())
	return err
}

func nullStr(s string) any {
	if s == "" {
		return nil
	}
	return s
}

func (s *Store) GetOAuthClient(ctx context.Context, id string) (*OAuthClient, error) {
	var c OAuthClient
	var secret sql.NullString
	var uris string
	var created int64
	err := s.DB.QueryRowContext(ctx, `SELECT id, secret_hash, name, redirect_uris, auth_method, created_at FROM oauth_clients WHERE id = ?`, id).
		Scan(&c.ID, &secret, &c.Name, &uris, &c.AuthMethod, &created)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	c.SecretHash = secret.String
	json.Unmarshal([]byte(uris), &c.RedirectURIs)
	c.CreatedAt = time.Unix(created, 0).UTC()
	return &c, nil
}

type OAuthRequest struct {
	ID            string `json:"id"`
	ClientID      string `json:"client_id"`
	RedirectURI   string `json:"redirect_uri"`
	State         string `json:"-"`
	CodeChallenge string `json:"-"`
	Scope         string `json:"scope"`
	Resource      string `json:"resource"`
}

func (s *Store) CreateOAuthRequest(ctx context.Context, r *OAuthRequest, ttl time.Duration) error {
	_, err := s.DB.ExecContext(ctx, `INSERT INTO oauth_requests (id, client_id, redirect_uri, state, code_challenge, scope, resource, expires_at)
		VALUES (?, ?, ?, ?, ?, ?, ?, ?)`, r.ID, r.ClientID, r.RedirectURI, r.State, r.CodeChallenge, r.Scope, r.Resource,
		time.Now().Add(ttl).Unix())
	return err
}

func (s *Store) GetOAuthRequest(ctx context.Context, id string) (*OAuthRequest, error) {
	var r OAuthRequest
	err := s.DB.QueryRowContext(ctx, `SELECT id, client_id, redirect_uri, COALESCE(state,''), code_challenge, COALESCE(scope,''),
		COALESCE(resource,'') FROM oauth_requests WHERE id = ? AND expires_at > ?`, id, now()).
		Scan(&r.ID, &r.ClientID, &r.RedirectURI, &r.State, &r.CodeChallenge, &r.Scope, &r.Resource)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, ErrNotFound
	}
	return &r, err
}

func (s *Store) DeleteOAuthRequest(ctx context.Context, id string) error {
	_, err := s.DB.ExecContext(ctx, `DELETE FROM oauth_requests WHERE id = ?`, id)
	return err
}

// CreateGrantAndCode records an approved authorization and returns a one-time code.
func (s *Store) CreateGrantAndCode(ctx context.Context, r *OAuthRequest) (string, error) {
	grantID := NewID()
	code := RandomToken("")
	tx, err := s.DB.BeginTx(ctx, nil)
	if err != nil {
		return "", err
	}
	defer tx.Rollback()
	if _, err := tx.ExecContext(ctx, `INSERT INTO oauth_grants (id, client_id, scope, created_at) VALUES (?, ?, ?, ?)`,
		grantID, r.ClientID, r.Scope, now()); err != nil {
		return "", err
	}
	if _, err := tx.ExecContext(ctx, `INSERT INTO oauth_codes (code_hash, client_id, grant_id, redirect_uri, code_challenge, scope, expires_at)
		VALUES (?, ?, ?, ?, ?, ?, ?)`, Hash(code), r.ClientID, grantID, r.RedirectURI, r.CodeChallenge, r.Scope,
		time.Now().Add(2*time.Minute).Unix()); err != nil {
		return "", err
	}
	if _, err := tx.ExecContext(ctx, `DELETE FROM oauth_requests WHERE id = ?`, r.ID); err != nil {
		return "", err
	}
	return code, tx.Commit()
}

type OAuthCode struct {
	ClientID, GrantID, RedirectURI, CodeChallenge, Scope string
}

// ConsumeCode returns and deletes a valid authorization code.
func (s *Store) ConsumeCode(ctx context.Context, code string) (*OAuthCode, error) {
	var c OAuthCode
	tx, err := s.DB.BeginTx(ctx, nil)
	if err != nil {
		return nil, err
	}
	defer tx.Rollback()
	err = tx.QueryRowContext(ctx, `SELECT client_id, grant_id, redirect_uri, code_challenge, COALESCE(scope,'') FROM oauth_codes
		WHERE code_hash = ? AND expires_at > ?`, Hash(code), now()).Scan(&c.ClientID, &c.GrantID, &c.RedirectURI, &c.CodeChallenge, &c.Scope)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	if _, err := tx.ExecContext(ctx, `DELETE FROM oauth_codes WHERE code_hash = ?`, Hash(code)); err != nil {
		return nil, err
	}
	return &c, tx.Commit()
}

// IssueTokens creates an access and a refresh token for a grant.
func (s *Store) IssueTokens(ctx context.Context, grantID string, accessTTL, refreshTTL time.Duration) (access, refresh string, err error) {
	access = RandomToken("cca_")
	refresh = RandomToken("ccr_")
	tx, err := s.DB.BeginTx(ctx, nil)
	if err != nil {
		return "", "", err
	}
	defer tx.Rollback()
	if _, err = tx.ExecContext(ctx, `INSERT INTO oauth_tokens (token_hash, kind, grant_id, expires_at) VALUES (?, 'access', ?, ?), (?, 'refresh', ?, ?)`,
		Hash(access), grantID, time.Now().Add(accessTTL).Unix(), Hash(refresh), grantID, time.Now().Add(refreshTTL).Unix()); err != nil {
		return "", "", err
	}
	if _, err = tx.ExecContext(ctx, `UPDATE oauth_grants SET last_used_at = ? WHERE id = ?`, now(), grantID); err != nil {
		return "", "", err
	}
	return access, refresh, tx.Commit()
}

type TokenInfo struct {
	GrantID   string
	ClientID  string
	Scope     string
	ExpiresAt time.Time
}

// LookupToken validates a token of kind access|refresh against a non-revoked grant.
func (s *Store) LookupToken(ctx context.Context, tok, kind string) (*TokenInfo, error) {
	var ti TokenInfo
	var exp int64
	err := s.DB.QueryRowContext(ctx, `SELECT t.grant_id, g.client_id, COALESCE(g.scope,''), t.expires_at FROM oauth_tokens t
		JOIN oauth_grants g ON g.id = t.grant_id
		WHERE t.token_hash = ? AND t.kind = ? AND t.expires_at > ? AND g.revoked = 0`, Hash(tok), kind, now()).
		Scan(&ti.GrantID, &ti.ClientID, &ti.Scope, &exp)
	if errors.Is(err, sql.ErrNoRows) {
		return nil, ErrNotFound
	}
	if err != nil {
		return nil, err
	}
	ti.ExpiresAt = time.Unix(exp, 0)
	return &ti, nil
}

func (s *Store) DeleteToken(ctx context.Context, tok string) error {
	_, err := s.DB.ExecContext(ctx, `DELETE FROM oauth_tokens WHERE token_hash = ?`, Hash(tok))
	return err
}

func (s *Store) TouchGrant(ctx context.Context, grantID string) {
	s.DB.ExecContext(ctx, `UPDATE oauth_grants SET last_used_at = ? WHERE id = ?`, now(), grantID)
}

type OAuthGrant struct {
	ID         string     `json:"id"`
	ClientID   string     `json:"client_id"`
	ClientName string     `json:"client_name"`
	Agent      string     `json:"agent"`      // harness the client belongs to, see package agent
	AgentName  string     `json:"agent_name"` // its name as shown to the user
	Scope      string     `json:"scope"`
	CreatedAt  time.Time  `json:"created_at"`
	LastUsedAt *time.Time `json:"last_used_at"`
}

func (s *Store) ListGrants(ctx context.Context) ([]OAuthGrant, error) {
	rows, err := s.DB.QueryContext(ctx, `SELECT g.id, g.client_id, COALESCE(c.name,''), COALESCE(g.scope,''), g.created_at, g.last_used_at
		FROM oauth_grants g LEFT JOIN oauth_clients c ON c.id = g.client_id WHERE g.revoked = 0 ORDER BY g.created_at DESC`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []OAuthGrant{}
	for rows.Next() {
		var g OAuthGrant
		var c int64
		var u sql.NullInt64
		if err := rows.Scan(&g.ID, &g.ClientID, &g.ClientName, &g.Scope, &c, &u); err != nil {
			return nil, err
		}
		a := agent.Identify(g.ClientName)
		g.Agent, g.AgentName = a.ID, a.Name
		g.CreatedAt = time.Unix(c, 0).UTC()
		g.LastUsedAt = ts(u)
		out = append(out, g)
	}
	return out, rows.Err()
}

func (s *Store) RevokeGrant(ctx context.Context, id string) error {
	res, err := s.DB.ExecContext(ctx, `UPDATE oauth_grants SET revoked = 1 WHERE id = ? AND revoked = 0`, id)
	if err != nil {
		return err
	}
	if n, _ := res.RowsAffected(); n == 0 {
		return ErrNotFound
	}
	_, err = s.DB.ExecContext(ctx, `DELETE FROM oauth_tokens WHERE grant_id = ?`, id)
	return err
}
