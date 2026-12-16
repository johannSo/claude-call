// Package store persists Claude Call state in SQLite.
package store

import (
	"context"
	"crypto/rand"
	"crypto/sha256"
	"database/sql"
	"encoding/base64"
	"encoding/hex"
	"errors"
	"fmt"
	"time"

	_ "modernc.org/sqlite"
)

var ErrNotFound = errors.New("not found")

type Store struct {
	DB *sql.DB
}

var migrations = []string{
	`CREATE TABLE settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
	CREATE TABLE sessions (id_hash TEXT PRIMARY KEY, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL);
	CREATE TABLE devices (
		id TEXT PRIMARY KEY, name TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE,
		created_at INTEGER NOT NULL, last_seen_at INTEGER,
		push_endpoint TEXT, push_p256dh TEXT, push_auth TEXT,
		push_status TEXT NOT NULL DEFAULT 'none', push_last_ok_at INTEGER, push_error TEXT
	);
	CREATE TABLE pairing_codes (code_hash TEXT PRIMARY KEY, expires_at INTEGER NOT NULL);
	CREATE TABLE calls (
		id TEXT PRIMARY KEY, device_id TEXT NOT NULL, source TEXT NOT NULL, reason TEXT NOT NULL,
		status TEXT NOT NULL, end_reason TEXT, client_name TEXT,
		created_at INTEGER NOT NULL, answered_at INTEGER, ended_at INTEGER
	);
	CREATE INDEX calls_created ON calls(created_at DESC);
	CREATE TABLE transcript (
		id INTEGER PRIMARY KEY AUTOINCREMENT, call_id TEXT NOT NULL, role TEXT NOT NULL,
		text TEXT NOT NULL, interrupted INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL
	);
	CREATE INDEX transcript_call ON transcript(call_id, id);
	CREATE TABLE api_tokens (
		id TEXT PRIMARY KEY, name TEXT NOT NULL, token_hash TEXT NOT NULL UNIQUE,
		created_at INTEGER NOT NULL, last_used_at INTEGER
	);
	CREATE TABLE oauth_clients (
		id TEXT PRIMARY KEY, secret_hash TEXT, name TEXT NOT NULL, redirect_uris TEXT NOT NULL,
		auth_method TEXT NOT NULL, created_at INTEGER NOT NULL
	);
	CREATE TABLE oauth_requests (
		id TEXT PRIMARY KEY, client_id TEXT NOT NULL, redirect_uri TEXT NOT NULL, state TEXT,
		code_challenge TEXT NOT NULL, scope TEXT, resource TEXT, expires_at INTEGER NOT NULL
	);
	CREATE TABLE oauth_codes (
		code_hash TEXT PRIMARY KEY, client_id TEXT NOT NULL, grant_id TEXT NOT NULL, redirect_uri TEXT NOT NULL,
		code_challenge TEXT NOT NULL, scope TEXT, expires_at INTEGER NOT NULL
	);
	CREATE TABLE oauth_grants (
		id TEXT PRIMARY KEY, client_id TEXT NOT NULL, scope TEXT, created_at INTEGER NOT NULL,
		last_used_at INTEGER, revoked INTEGER NOT NULL DEFAULT 0
	);
	CREATE TABLE oauth_tokens (
		token_hash TEXT PRIMARY KEY, kind TEXT NOT NULL, grant_id TEXT NOT NULL, expires_at INTEGER NOT NULL
	);
	CREATE INDEX oauth_tokens_grant ON oauth_tokens(grant_id);`,
	`ALTER TABLE devices ADD COLUMN kind TEXT NOT NULL DEFAULT 'android';
	ALTER TABLE calls ADD COLUMN answered_by TEXT;`,
	`ALTER TABLE calls ADD COLUMN agent TEXT;`,
}

// Open opens (and migrates) the database at path.
func Open(path string) (*Store, error) {
	db, err := sql.Open("sqlite", "file:"+path+"?_pragma=busy_timeout(5000)&_pragma=journal_mode(WAL)&_pragma=foreign_keys(on)")
	if err != nil {
		return nil, err
	}
	db.SetMaxOpenConns(1)
	s := &Store{DB: db}
	if err := s.migrate(); err != nil {
		db.Close()
		return nil, err
	}
	return s, nil
}

func (s *Store) Close() error { return s.DB.Close() }

func (s *Store) migrate() error {
	if _, err := s.DB.Exec(`CREATE TABLE IF NOT EXISTS schema_version (v INTEGER NOT NULL)`); err != nil {
		return err
	}
	var v int
	err := s.DB.QueryRow(`SELECT v FROM schema_version`).Scan(&v)
	if errors.Is(err, sql.ErrNoRows) {
		if _, err := s.DB.Exec(`INSERT INTO schema_version (v) VALUES (0)`); err != nil {
			return err
		}
	} else if err != nil {
		return err
	}
	for i := v; i < len(migrations); i++ {
		tx, err := s.DB.Begin()
		if err != nil {
			return err
		}
		if _, err := tx.Exec(migrations[i]); err != nil {
			tx.Rollback()
			return fmt.Errorf("migration %d: %w", i+1, err)
		}
		if _, err := tx.Exec(`UPDATE schema_version SET v = ?`, i+1); err != nil {
			tx.Rollback()
			return err
		}
		if err := tx.Commit(); err != nil {
			return err
		}
	}
	return nil
}

// --- helpers ---

// Hash is the storage form of every secret token.
func Hash(secret string) string {
	h := sha256.Sum256([]byte(secret))
	return hex.EncodeToString(h[:])
}

// RandomToken returns prefix + 32 random bytes, base64url.
func RandomToken(prefix string) string {
	b := make([]byte, 32)
	rand.Read(b)
	return prefix + base64.RawURLEncoding.EncodeToString(b)
}

// NewID returns a short random id.
func NewID() string {
	b := make([]byte, 9)
	rand.Read(b)
	return base64.RawURLEncoding.EncodeToString(b)
}

func now() int64 { return time.Now().Unix() }

func ts(v sql.NullInt64) *time.Time {
	if !v.Valid {
		return nil
	}
	t := time.Unix(v.Int64, 0).UTC()
	return &t
}

// --- settings (JSON blobs) ---

func (s *Store) GetSetting(ctx context.Context, key string) (string, error) {
	var v string
	err := s.DB.QueryRowContext(ctx, `SELECT value FROM settings WHERE key = ?`, key).Scan(&v)
	if errors.Is(err, sql.ErrNoRows) {
		return "", ErrNotFound
	}
	return v, err
}

func (s *Store) PutSetting(ctx context.Context, key, value string) error {
	_, err := s.DB.ExecContext(ctx, `INSERT INTO settings (key, value) VALUES (?, ?)
		ON CONFLICT(key) DO UPDATE SET value = excluded.value`, key, value)
	return err
}

// --- admin sessions ---

func (s *Store) CreateSession(ctx context.Context, ttl time.Duration) (string, error) {
	tok := RandomToken("")
	_, err := s.DB.ExecContext(ctx, `INSERT INTO sessions (id_hash, created_at, expires_at) VALUES (?, ?, ?)`,
		Hash(tok), now(), time.Now().Add(ttl).Unix())
	return tok, err
}

func (s *Store) ValidSession(ctx context.Context, tok string) bool {
	var exp int64
	err := s.DB.QueryRowContext(ctx, `SELECT expires_at FROM sessions WHERE id_hash = ?`, Hash(tok)).Scan(&exp)
	return err == nil && exp > now()
}

func (s *Store) DeleteSession(ctx context.Context, tok string) error {
	_, err := s.DB.ExecContext(ctx, `DELETE FROM sessions WHERE id_hash = ?`, Hash(tok))
	return err
}

// Cleanup removes expired short-lived rows.
func (s *Store) Cleanup(ctx context.Context) {
	n := now()
	s.DB.ExecContext(ctx, `DELETE FROM sessions WHERE expires_at < ?`, n)
	s.DB.ExecContext(ctx, `DELETE FROM pairing_codes WHERE expires_at < ?`, n)
	s.DB.ExecContext(ctx, `DELETE FROM oauth_requests WHERE expires_at < ?`, n)
	s.DB.ExecContext(ctx, `DELETE FROM oauth_codes WHERE expires_at < ?`, n)
	s.DB.ExecContext(ctx, `DELETE FROM oauth_tokens WHERE expires_at < ?`, n)
}
