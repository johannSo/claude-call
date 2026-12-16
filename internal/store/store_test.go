package store

import (
	"context"
	"database/sql"
	"path/filepath"
	"testing"
	"time"
)

func openTest(t *testing.T) *Store {
	t.Helper()
	st, err := Open(filepath.Join(t.TempDir(), "test.db"))
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { st.Close() })
	return st
}

func pair(t *testing.T, st *Store, name, kind string) *Device {
	t.Helper()
	code, _, err := st.CreatePairingCode(context.Background(), time.Minute)
	if err != nil {
		t.Fatal(err)
	}
	d, _, err := st.RegisterDevice(context.Background(), code, name, kind)
	if err != nil {
		t.Fatal(err)
	}
	return d
}

func TestRegisterDeviceKind(t *testing.T) {
	st := openTest(t)
	d := pair(t, st, "", KindDesktop)
	if d.Kind != KindDesktop || d.Name != "Desktop" {
		t.Fatalf("desktop = %+v", d)
	}
	d = pair(t, st, "", "")
	if d.Kind != KindAndroid || d.Name != "Android" {
		t.Fatalf("default = %+v", d)
	}
}

func TestCallAnsweredBy(t *testing.T) {
	st := openTest(t)
	ctx := context.Background()
	dev := pair(t, st, "Handy", KindAndroid)
	rec := &CallRecord{ID: NewID(), DeviceID: "", Source: "test", Reason: "x", Status: "ringing", CreatedAt: time.Now().UTC()}
	if err := st.InsertCall(ctx, rec); err != nil {
		t.Fatal(err)
	}
	if err := st.MarkCallAnswered(ctx, rec.ID, dev.ID); err != nil {
		t.Fatal(err)
	}
	got, err := st.GetCall(ctx, rec.ID)
	if err != nil {
		t.Fatal(err)
	}
	if got.AnsweredBy != dev.ID || got.AnsweredByName != dev.Name || got.Status != "active" {
		t.Fatalf("call = %+v", got)
	}
}

func TestMigrationKeepsExistingDevices(t *testing.T) {
	path := filepath.Join(t.TempDir(), "old.db")
	db, err := sql.Open("sqlite", "file:"+path)
	if err != nil {
		t.Fatal(err)
	}
	// A database as left behind by migration 1 only.
	for _, q := range []string{
		migrations[0],
		`CREATE TABLE schema_version (v INTEGER NOT NULL)`,
		`INSERT INTO schema_version (v) VALUES (1)`,
		`INSERT INTO devices (id, name, token_hash, created_at) VALUES ('d1', 'Altes Handy', 'h', 1)`,
	} {
		if _, err := db.Exec(q); err != nil {
			t.Fatal(err)
		}
	}
	db.Close()

	st, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer st.Close()
	d, err := st.GetDevice(context.Background(), "d1")
	if err != nil {
		t.Fatal(err)
	}
	if d.Kind != KindAndroid || d.Name != "Altes Handy" {
		t.Fatalf("device = %+v", d)
	}
}

// Calls from before the agent was stored get it from the client name.
func TestMigrationDerivesAgentOfOldCalls(t *testing.T) {
	path := filepath.Join(t.TempDir(), "old.db")
	db, err := sql.Open("sqlite", "file:"+path)
	if err != nil {
		t.Fatal(err)
	}
	for _, q := range []string{
		migrations[0], migrations[1],
		`CREATE TABLE schema_version (v INTEGER NOT NULL)`,
		`INSERT INTO schema_version (v) VALUES (2)`,
		`INSERT INTO calls (id, device_id, source, reason, status, client_name, created_at) VALUES
			('c1', '', 'mcp', 'x', 'ended', 'Claude Code (claude-call)', 3),
			('c2', '', 'test', 'x', 'ended', 'Echo-Bot', 2),
			('c3', '', 'mcp', 'x', 'ended', NULL, 1)`,
	} {
		if _, err := db.Exec(q); err != nil {
			t.Fatal(err)
		}
	}
	db.Close()

	st, err := Open(path)
	if err != nil {
		t.Fatal(err)
	}
	defer st.Close()
	calls, _, err := st.ListCalls(context.Background(), 10, 0)
	if err != nil || len(calls) != 3 {
		t.Fatalf("calls: %v, %v", calls, err)
	}
	for i, want := range [][2]string{{"claude", "Claude"}, {"test", "Echo-Bot"}, {"other", "KI-Assistent"}} {
		if c := calls[i]; c.Agent != want[0] || c.AgentName != want[1] {
			t.Errorf("%s: agent %q %q, want %v", c.ID, c.Agent, c.AgentName, want)
		}
	}
}
