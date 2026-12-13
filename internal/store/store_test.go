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
