package devicehub

import (
	"sync"
	"testing"
)

type fakeConn struct {
	mu     sync.Mutex
	sent   []any
	closed []int
	err    error
}

func (f *fakeConn) SendJSON(v any) error {
	f.mu.Lock()
	defer f.mu.Unlock()
	if f.err != nil {
		return f.err
	}
	f.sent = append(f.sent, v)
	return nil
}

func (f *fakeConn) Close(code int, reason string) {
	f.mu.Lock()
	defer f.mu.Unlock()
	f.closed = append(f.closed, code)
}

func (f *fakeConn) closeCodes() []int {
	f.mu.Lock()
	defer f.mu.Unlock()
	return append([]int(nil), f.closed...)
}

func TestAttachReplacesOldConnection(t *testing.T) {
	h := New()
	a, b := &fakeConn{}, &fakeConn{}
	detachA := h.Attach("d1", a)
	h.Attach("d1", b)
	if got := a.closeCodes(); len(got) != 1 || got[0] != CloseReplaced {
		t.Fatalf("first conn close codes = %v, want [4000]", got)
	}
	detachA()
	if !h.State("d1").Connected {
		t.Fatal("detach of old conn disconnected the new one")
	}
	if !h.Send("d1", "x") || len(b.sent) != 1 {
		t.Fatal("new conn did not receive message")
	}
}

func TestPresence(t *testing.T) {
	h := New()
	detach := h.Attach("d1", &fakeConn{})
	if s := h.State("d1"); !s.Connected || s.PresenceKnown || s.Active || s.DND {
		t.Fatalf("after attach: %+v", s)
	}
	h.SetPresence("d1", true, false)
	if s := h.State("d1"); !s.PresenceKnown || !s.Active || s.DND {
		t.Fatalf("after presence: %+v", s)
	}
	h.SetPresence("d1", true, true)
	if s := h.State("d1"); !s.DND {
		t.Fatalf("dnd not set: %+v", s)
	}
	detach()
	if s := h.State("d1"); s.Connected || s.PresenceKnown || s.Active || s.DND {
		t.Fatalf("after detach: %+v", s)
	}
	// A new connection starts without a known presence again.
	h.Attach("d1", &fakeConn{})
	if s := h.State("d1"); !s.Connected || s.PresenceKnown {
		t.Fatalf("after reattach: %+v", s)
	}
}

func TestSendToUnknownDeviceIsFalse(t *testing.T) {
	if New().Send("nope", "x") {
		t.Fatal("Send to unknown device returned true")
	}
}

func TestKickClosesWithCode(t *testing.T) {
	h := New()
	c := &fakeConn{}
	h.Attach("d1", c)
	h.Kick("d1", CloseRemoved, "removed")
	if got := c.closeCodes(); len(got) != 1 || got[0] != 4003 {
		t.Fatalf("close codes = %v, want [4003]", got)
	}
	if h.State("d1").Connected {
		t.Fatal("still connected after kick")
	}
}
