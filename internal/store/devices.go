package store

import (
	"context"
	"database/sql"
	"errors"
	"time"
)

// Device kinds.
const (
	KindAndroid = "android"
	KindDesktop = "desktop"
)

type Device struct {
	ID           string     `json:"id"`
	Name         string     `json:"name"`
	Kind         string     `json:"kind"`
	CreatedAt    time.Time  `json:"created_at"`
	LastSeenAt   *time.Time `json:"last_seen_at"`
	PushEndpoint string     `json:"push_endpoint,omitempty"`
	PushP256dh   string     `json:"-"`
	PushAuth     string     `json:"-"`
	PushStatus   string     `json:"push_status"` // none | ok | error | gone
	PushLastOkAt *time.Time `json:"push_last_ok_at"`
	PushError    string     `json:"push_error,omitempty"`
}

const deviceCols = `id, name, kind, created_at, last_seen_at, COALESCE(push_endpoint,''), COALESCE(push_p256dh,''),
	COALESCE(push_auth,''), push_status, push_last_ok_at, COALESCE(push_error,'')`

func scanDevice(sc interface{ Scan(...any) error }) (*Device, error) {
	var d Device
	var created int64
	var seen, ok sql.NullInt64
	if err := sc.Scan(&d.ID, &d.Name, &d.Kind, &created, &seen, &d.PushEndpoint, &d.PushP256dh, &d.PushAuth,
		&d.PushStatus, &ok, &d.PushError); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return nil, ErrNotFound
		}
		return nil, err
	}
	d.CreatedAt = time.Unix(created, 0).UTC()
	d.LastSeenAt = ts(seen)
	d.PushLastOkAt = ts(ok)
	return &d, nil
}

// CreatePairingCode stores a one-time 12-character code valid for ttl and returns it.
func (s *Store) CreatePairingCode(ctx context.Context, ttl time.Duration) (string, time.Time, error) {
	code := RandomToken("")[:12]
	exp := time.Now().Add(ttl)
	_, err := s.DB.ExecContext(ctx, `INSERT INTO pairing_codes (code_hash, expires_at) VALUES (?, ?)`, Hash(code), exp.Unix())
	return code, exp, err
}

// RegisterDevice consumes a pairing code and creates a device with a new token.
func (s *Store) RegisterDevice(ctx context.Context, code, name, kind string) (*Device, string, error) {
	tx, err := s.DB.BeginTx(ctx, nil)
	if err != nil {
		return nil, "", err
	}
	defer tx.Rollback()
	res, err := tx.ExecContext(ctx, `DELETE FROM pairing_codes WHERE code_hash = ? AND expires_at > ?`, Hash(code), now())
	if err != nil {
		return nil, "", err
	}
	if n, _ := res.RowsAffected(); n != 1 {
		return nil, "", ErrNotFound
	}
	tok := RandomToken("ccd_")
	id := NewID()
	if kind == "" {
		kind = KindAndroid
	}
	if name == "" {
		name = "Android"
		if kind == KindDesktop {
			name = "Desktop"
		}
	}
	if _, err := tx.ExecContext(ctx, `INSERT INTO devices (id, name, kind, token_hash, created_at, last_seen_at) VALUES (?, ?, ?, ?, ?, ?)`,
		id, name, kind, Hash(tok), now(), now()); err != nil {
		return nil, "", err
	}
	if err := tx.Commit(); err != nil {
		return nil, "", err
	}
	d, err := s.GetDevice(ctx, id)
	return d, tok, err
}

func (s *Store) DeviceByToken(ctx context.Context, tok string) (*Device, error) {
	d, err := scanDevice(s.DB.QueryRowContext(ctx, `SELECT `+deviceCols+` FROM devices WHERE token_hash = ?`, Hash(tok)))
	if err == nil {
		s.DB.ExecContext(ctx, `UPDATE devices SET last_seen_at = ? WHERE id = ?`, now(), d.ID)
	}
	return d, err
}

func (s *Store) GetDevice(ctx context.Context, id string) (*Device, error) {
	return scanDevice(s.DB.QueryRowContext(ctx, `SELECT `+deviceCols+` FROM devices WHERE id = ?`, id))
}

func (s *Store) ListDevices(ctx context.Context) ([]*Device, error) {
	rows, err := s.DB.QueryContext(ctx, `SELECT `+deviceCols+` FROM devices ORDER BY COALESCE(last_seen_at, created_at) DESC`)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []*Device{}
	for rows.Next() {
		d, err := scanDevice(rows)
		if err != nil {
			return nil, err
		}
		out = append(out, d)
	}
	return out, rows.Err()
}

func (s *Store) RenameDevice(ctx context.Context, id, name string) error {
	_, err := s.DB.ExecContext(ctx, `UPDATE devices SET name = ? WHERE id = ?`, name, id)
	return err
}

func (s *Store) DeleteDevice(ctx context.Context, id string) error {
	res, err := s.DB.ExecContext(ctx, `DELETE FROM devices WHERE id = ?`, id)
	if err != nil {
		return err
	}
	if n, _ := res.RowsAffected(); n == 0 {
		return ErrNotFound
	}
	return nil
}

func (s *Store) SetDevicePush(ctx context.Context, id, endpoint, p256dh, auth string) error {
	_, err := s.DB.ExecContext(ctx, `UPDATE devices SET push_endpoint = ?, push_p256dh = ?, push_auth = ?,
		push_status = 'registered', push_error = NULL WHERE id = ?`, endpoint, p256dh, auth, id)
	return err
}

func (s *Store) SetPushResult(ctx context.Context, id string, status string, errMsg string) error {
	if status == "ok" {
		_, err := s.DB.ExecContext(ctx, `UPDATE devices SET push_status = 'ok', push_last_ok_at = ?, push_error = NULL WHERE id = ?`, now(), id)
		return err
	}
	_, err := s.DB.ExecContext(ctx, `UPDATE devices SET push_status = ?, push_error = ? WHERE id = ?`, status, errMsg, id)
	return err
}
