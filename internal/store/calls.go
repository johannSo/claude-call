package store

import (
	"context"
	"database/sql"
	"errors"
	"time"

	"github.com/johannSo/claude-call/internal/agent"
)

type CallRecord struct {
	ID         string `json:"id"`
	DeviceID   string `json:"device_id"`
	DeviceName string `json:"device_name"`
	// DeviceID/DeviceName: target device if the call went to one specific device.
	AnsweredBy     string     `json:"answered_by,omitempty"`
	AnsweredByName string     `json:"answered_by_name,omitempty"`
	Source         string     `json:"source"` // mcp | test
	ClientName     string     `json:"client_name,omitempty"`
	Agent          string     `json:"agent"`      // ID of the harness that called, see package agent
	AgentName      string     `json:"agent_name"` // its name as shown to the user (not stored)
	Reason         string     `json:"reason"`
	Status         string     `json:"status"` // ringing | active | ended
	EndReason      string     `json:"end_reason,omitempty"`
	CreatedAt      time.Time  `json:"created_at"`
	AnsweredAt     *time.Time `json:"answered_at"`
	EndedAt        *time.Time `json:"ended_at"`
}

type TranscriptLine struct {
	ID          int64     `json:"id"`
	Role        string    `json:"role"` // user | assistant | system
	Text        string    `json:"text"`
	Interrupted bool      `json:"interrupted"`
	CreatedAt   time.Time `json:"created_at"`
}

func (s *Store) InsertCall(ctx context.Context, c *CallRecord) error {
	_, err := s.DB.ExecContext(ctx, `INSERT INTO calls (id, device_id, source, reason, status, client_name, agent, created_at)
		VALUES (?, ?, ?, ?, ?, ?, NULLIF(?, ''), ?)`, c.ID, c.DeviceID, c.Source, c.Reason, c.Status, c.ClientName,
		c.Agent, c.CreatedAt.Unix())
	return err
}

func (s *Store) MarkCallAnswered(ctx context.Context, id, deviceID string) error {
	_, err := s.DB.ExecContext(ctx, `UPDATE calls SET status = 'active', answered_at = ?, answered_by = ? WHERE id = ?`, now(), deviceID, id)
	return err
}

func (s *Store) MarkCallEnded(ctx context.Context, id, reason string) error {
	_, err := s.DB.ExecContext(ctx, `UPDATE calls SET status = 'ended', end_reason = ?, ended_at = ? WHERE id = ?`, reason, now(), id)
	return err
}

// EndDanglingCalls marks calls left "ringing"/"active" by a previous process as ended.
func (s *Store) EndDanglingCalls(ctx context.Context) error {
	_, err := s.DB.ExecContext(ctx, `UPDATE calls SET status = 'ended', end_reason = 'server_restart', ended_at = ?
		WHERE status != 'ended'`, now())
	return err
}

const callCols = `c.id, c.device_id, COALESCE(d.name, ''), c.source, COALESCE(c.client_name,''), c.reason, c.status,
	COALESCE(c.end_reason,''), c.created_at, c.answered_at, c.ended_at,
	COALESCE(c.answered_by,''), COALESCE(a.name, ''), COALESCE(c.agent,'')`

func scanCall(sc interface{ Scan(...any) error }) (*CallRecord, error) {
	var c CallRecord
	var created int64
	var ans, end sql.NullInt64
	if err := sc.Scan(&c.ID, &c.DeviceID, &c.DeviceName, &c.Source, &c.ClientName, &c.Reason, &c.Status,
		&c.EndReason, &created, &ans, &end, &c.AnsweredBy, &c.AnsweredByName, &c.Agent); err != nil {
		if errors.Is(err, sql.ErrNoRows) {
			return nil, ErrNotFound
		}
		return nil, err
	}
	a := agent.ForCall(c.Agent, c.Source, c.ClientName)
	c.Agent, c.AgentName = a.ID, a.Name
	c.CreatedAt = time.Unix(created, 0).UTC()
	c.AnsweredAt = ts(ans)
	c.EndedAt = ts(end)
	return &c, nil
}

func (s *Store) GetCall(ctx context.Context, id string) (*CallRecord, error) {
	return scanCall(s.DB.QueryRowContext(ctx, `SELECT `+callCols+` FROM calls c LEFT JOIN devices d ON d.id = c.device_id LEFT JOIN devices a ON a.id = c.answered_by WHERE c.id = ?`, id))
}

func (s *Store) ListCalls(ctx context.Context, limit, offset int) ([]*CallRecord, int, error) {
	var total int
	if err := s.DB.QueryRowContext(ctx, `SELECT COUNT(*) FROM calls`).Scan(&total); err != nil {
		return nil, 0, err
	}
	rows, err := s.DB.QueryContext(ctx, `SELECT `+callCols+` FROM calls c LEFT JOIN devices d ON d.id = c.device_id LEFT JOIN devices a ON a.id = c.answered_by
		ORDER BY c.created_at DESC LIMIT ? OFFSET ?`, limit, offset)
	if err != nil {
		return nil, 0, err
	}
	defer rows.Close()
	out := []*CallRecord{}
	for rows.Next() {
		c, err := scanCall(rows)
		if err != nil {
			return nil, 0, err
		}
		out = append(out, c)
	}
	return out, total, rows.Err()
}

// CountCallsSince counts MCP calls created after t (for rate limiting).
func (s *Store) CountCallsSince(ctx context.Context, t time.Time) (int, error) {
	var n int
	err := s.DB.QueryRowContext(ctx, `SELECT COUNT(*) FROM calls WHERE source = 'mcp' AND created_at >= ?`, t.Unix()).Scan(&n)
	return n, err
}

func (s *Store) DeleteCall(ctx context.Context, id string) error {
	if _, err := s.DB.ExecContext(ctx, `DELETE FROM transcript WHERE call_id = ?`, id); err != nil {
		return err
	}
	_, err := s.DB.ExecContext(ctx, `DELETE FROM calls WHERE id = ?`, id)
	return err
}

func (s *Store) AddTranscript(ctx context.Context, callID, role, text string, interrupted bool) (*TranscriptLine, error) {
	n := time.Now().UTC()
	res, err := s.DB.ExecContext(ctx, `INSERT INTO transcript (call_id, role, text, interrupted, created_at) VALUES (?, ?, ?, ?, ?)`,
		callID, role, text, interrupted, n.Unix())
	if err != nil {
		return nil, err
	}
	id, _ := res.LastInsertId()
	return &TranscriptLine{ID: id, Role: role, Text: text, Interrupted: interrupted, CreatedAt: n}, nil
}

func (s *Store) Transcript(ctx context.Context, callID string) ([]TranscriptLine, error) {
	rows, err := s.DB.QueryContext(ctx, `SELECT id, role, text, interrupted, created_at FROM transcript WHERE call_id = ? ORDER BY id`, callID)
	if err != nil {
		return nil, err
	}
	defer rows.Close()
	out := []TranscriptLine{}
	for rows.Next() {
		var l TranscriptLine
		var created int64
		if err := rows.Scan(&l.ID, &l.Role, &l.Text, &l.Interrupted, &created); err != nil {
			return nil, err
		}
		l.CreatedAt = time.Unix(created, 0).UTC()
		out = append(out, l)
	}
	return out, rows.Err()
}
