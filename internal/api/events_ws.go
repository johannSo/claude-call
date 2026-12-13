package api

import (
	"context"
	"encoding/json"
	"net/http"
	"sync"
	"time"

	"github.com/coder/websocket"

	"github.com/johannSo/claude-call/internal/devicehub"
	"github.com/johannSo/claude-call/internal/store"
)

const (
	eventsProtocol     = 1
	eventsPingInterval = 20 * time.Second
	eventsPongTimeout  = 10 * time.Second
)

// eventsHelloTimeout is how long a new connection may take to send hello (a variable for tests).
var eventsHelloTimeout = 10 * time.Second

// requireHeaderToken refuses requests without an Authorization header: the event
// WebSocket does not take the device token from ?token=.
func requireHeaderToken(h http.Handler) http.Handler {
	return http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		if bearer(r) == "" {
			writeErr(w, http.StatusUnauthorized, "Gerät nicht gekoppelt")
			return
		}
		h.ServeHTTP(w, r)
	})
}

// eventConn adapts the event WebSocket to devicehub.Conn.
type eventConn struct {
	conn *websocket.Conn
	ctx  context.Context

	// mu orders presence updates against Close: once Close has run, the read
	// loop applies no more presence, so a replaced connection cannot overwrite
	// the state of the connection that replaced it.
	mu     sync.Mutex
	closed bool
}

func (c *eventConn) SendJSON(v any) error {
	b, err := json.Marshal(v)
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(c.ctx, 5*time.Second)
	defer cancel()
	return c.conn.Write(ctx, websocket.MessageText, b)
}

// Close does not wait for the close handshake, so a peer that no longer answers
// cannot hold up the hub's caller (a reconnecting desktop or a removal).
func (c *eventConn) Close(code int, reason string) {
	c.mu.Lock()
	c.closed = true
	c.mu.Unlock()
	go c.conn.Close(websocket.StatusCode(code), reason)
}

// setPresence applies a presence message and reports false once the connection was closed.
func (c *eventConn) setPresence(hub *devicehub.Hub, deviceID string, active, dnd bool) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.closed {
		return false
	}
	hub.SetPresence(deviceID, active, dnd)
	return true
}

// handleDeviceEvents is the event WebSocket of a desktop.
// Protocol: the first message is {"t":"hello","protocol":1,"client_version":"…"};
// afterwards the desktop sends {"t":"presence","active":bool,"dnd":bool} and receives
// call events from the hub.
func (a *API) handleDeviceEvents(w http.ResponseWriter, r *http.Request, d *store.Device) {
	conn, err := websocket.Accept(w, r, &websocket.AcceptOptions{InsecureSkipVerify: true}) // auth is the device token
	if err != nil {
		return
	}
	defer conn.CloseNow()
	conn.SetReadLimit(16 << 10)
	ctx, cancel := context.WithCancel(context.WithoutCancel(r.Context()))
	defer cancel()

	// Not a deadline on the read: an expiring read context drops the socket without a close frame.
	helloTimer := time.AfterFunc(eventsHelloTimeout, func() {
		conn.Close(websocket.StatusPolicyViolation, "expected hello")
	})
	typ, data, err := conn.Read(ctx)
	if !helloTimer.Stop() {
		return // the timer is closing the connection
	}
	var hello struct {
		T             string `json:"t"`
		Protocol      int    `json:"protocol"`
		ClientVersion string `json:"client_version"`
	}
	if err != nil || typ != websocket.MessageText || json.Unmarshal(data, &hello) != nil || hello.T != "hello" {
		conn.Close(websocket.StatusPolicyViolation, "expected hello")
		return
	}
	if hello.Protocol != eventsProtocol {
		conn.Close(devicehub.CloseBadProtocol, "unsupported protocol")
		return
	}

	ec := &eventConn{conn: conn, ctx: ctx}
	detach := a.Hub.Attach(d.ID, ec)
	defer func() {
		detach()
		a.Bus.Publish("devices", nil)
	}()
	a.Bus.Publish("devices", nil)
	a.Log.Info("desktop connected", "device", d.Name, "client_version", hello.ClientVersion)
	defer a.Log.Info("desktop disconnected", "device", d.Name)
	// Calls are not touched before the first presence: until then it is unknown whether the
	// desktop is in "do not disturb".

	// Notice a dead connection even while nothing is sent.
	go func() {
		t := time.NewTicker(eventsPingInterval)
		defer t.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-t.C:
				pctx, pc := context.WithTimeout(ctx, eventsPongTimeout)
				err := conn.Ping(pctx)
				pc()
				if err != nil {
					cancel()
					conn.CloseNow()
					return
				}
			}
		}
	}()

	for {
		typ, data, err := conn.Read(ctx)
		if err != nil {
			return
		}
		if typ != websocket.MessageText {
			continue
		}
		var msg struct {
			T      string `json:"t"`
			Active bool   `json:"active"`
			DND    bool   `json:"dnd"`
		}
		if json.Unmarshal(data, &msg) != nil || msg.T != "presence" {
			continue
		}
		if !ec.setPresence(a.Hub, d.ID, msg.Active, msg.DND) {
			// Replaced or removed: keep reading until the close handshake ends, so the peer
			// sees the close code instead of a dropped connection.
			continue
		}
		a.Bus.Publish("devices", nil)
		a.Calls.DesktopChanged(ctx, d.ID)
	}
}
