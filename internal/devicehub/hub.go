// Package devicehub holds the event connections of desktop devices and
// whether they are currently active.
package devicehub

import (
	"sync"

	"github.com/johannSo/claude-call/internal/call"
)

const (
	CloseReplaced    = 4000
	CloseBadProtocol = 4001
	CloseRemoved     = 4003
)

// Conn is one event connection to a desktop.
type Conn interface {
	SendJSON(v any) error
	Close(code int, reason string)
}

type entry struct {
	conn Conn
	call.DesktopState
}

// Hub tracks the connected desktops by device ID.
type Hub struct {
	mu      sync.Mutex
	entries map[string]*entry
}

func New() *Hub {
	return &Hub{entries: map[string]*entry{}}
}

// Attach registers c for deviceID and closes a previous connection with
// CloseReplaced. The returned detach removes only this connection. The presence of a
// new connection is unknown until its first SetPresence.
func (h *Hub) Attach(deviceID string, c Conn) (detach func()) {
	e := &entry{conn: c, DesktopState: call.DesktopState{Connected: true}}
	h.mu.Lock()
	old := h.entries[deviceID]
	h.entries[deviceID] = e
	h.mu.Unlock()
	if old != nil {
		old.conn.Close(CloseReplaced, "replaced")
	}
	return func() {
		h.mu.Lock()
		defer h.mu.Unlock()
		if h.entries[deviceID] == e {
			delete(h.entries, deviceID)
		}
	}
}

func (h *Hub) SetPresence(deviceID string, active, dnd bool) {
	h.mu.Lock()
	defer h.mu.Unlock()
	if e := h.entries[deviceID]; e != nil {
		e.PresenceKnown, e.Active, e.DND = true, active, dnd
	}
}

func (h *Hub) State(deviceID string) call.DesktopState {
	h.mu.Lock()
	defer h.mu.Unlock()
	if e := h.entries[deviceID]; e != nil {
		return e.DesktopState
	}
	return call.DesktopState{}
}

// Send reports false if the device is not connected or sending fails.
func (h *Hub) Send(deviceID string, v any) bool {
	h.mu.Lock()
	e := h.entries[deviceID]
	h.mu.Unlock()
	if e == nil {
		return false
	}
	return e.conn.SendJSON(v) == nil
}

// Kick closes the connection of deviceID with the given code and forgets it.
func (h *Hub) Kick(deviceID string, code int, reason string) {
	h.mu.Lock()
	e := h.entries[deviceID]
	delete(h.entries, deviceID)
	h.mu.Unlock()
	if e != nil {
		e.conn.Close(code, reason)
	}
}
