package api

import (
	"context"
	"encoding/json"
	"net/http"
	"net/http/httptest"
	"strings"
	"testing"
	"time"

	"github.com/coder/websocket"

	"github.com/johannSo/claude-call/internal/call"
	"github.com/johannSo/claude-call/internal/devicehub"
	"github.com/johannSo/claude-call/internal/events"
	"github.com/johannSo/claude-call/internal/store"
)

func (e *deviceEnv) eventsURL() string {
	return "ws" + strings.TrimPrefix(e.srv.URL, "http") + "/api/v1/devices/me/events"
}

// dialEvents opens the event WebSocket with token in the Authorization header and sends hello.
func (e *deviceEnv) dialEvents(token string, protocol int) *websocket.Conn {
	e.t.Helper()
	conn, _, err := websocket.Dial(context.Background(), e.eventsURL(), &websocket.DialOptions{
		HTTPHeader: http.Header{"Authorization": {"Bearer " + token}}})
	if err != nil {
		e.t.Fatal(err)
	}
	e.t.Cleanup(func() { conn.CloseNow() })
	sendEvent(e.t, conn, map[string]any{"t": "hello", "protocol": protocol, "client_version": "test"})
	return conn
}

func sendEvent(t *testing.T, conn *websocket.Conn, v any) {
	t.Helper()
	b, _ := json.Marshal(v)
	ctx, cancel := context.WithTimeout(context.Background(), 5*time.Second)
	defer cancel()
	if err := conn.Write(ctx, websocket.MessageText, b); err != nil {
		t.Fatal(err)
	}
}

// eventReader reads a connection in the background, so pings and close frames are answered.
type eventReader struct {
	msgs chan map[string]any
	done chan error
}

func readEvents(conn *websocket.Conn) *eventReader {
	r := &eventReader{msgs: make(chan map[string]any, 16), done: make(chan error, 1)}
	go func() {
		for {
			_, b, err := conn.Read(context.Background())
			if err != nil {
				r.done <- err
				return
			}
			var m map[string]any
			if json.Unmarshal(b, &m) == nil {
				r.msgs <- m
			}
		}
	}()
	return r
}

func (r *eventReader) next(t *testing.T, typ string) map[string]any {
	t.Helper()
	select {
	case m := <-r.msgs:
		if m["t"] != typ {
			t.Fatalf("event = %v, want %q", m, typ)
		}
		return m
	case err := <-r.done:
		t.Fatalf("connection ended while waiting for %q: %v", typ, err)
	case <-time.After(5 * time.Second):
		t.Fatalf("no %q event received", typ)
	}
	return nil
}

func (r *eventReader) closed(t *testing.T) websocket.StatusCode {
	t.Helper()
	for {
		select {
		case m := <-r.msgs:
			t.Logf("event before close: %v", m)
		case err := <-r.done:
			return websocket.CloseStatus(err)
		case <-time.After(5 * time.Second):
			t.Fatal("connection was not closed")
		}
	}
}

func (e *deviceEnv) deviceID(token string) string {
	e.t.Helper()
	var me store.Device
	e.as(token, "GET", "/api/v1/devices/me", nil, http.StatusOK, &me)
	return me.ID
}

// waitDesktop waits until the hub's state of deviceID satisfies ok.
func (e *deviceEnv) waitDesktop(deviceID string, ok func(call.DesktopState) bool) {
	e.t.Helper()
	deadline := time.Now().Add(5 * time.Second)
	for !ok(e.hub.State(deviceID)) {
		if time.Now().After(deadline) {
			e.t.Fatalf("desktop state = %+v", e.hub.State(deviceID))
		}
		time.Sleep(5 * time.Millisecond)
	}
}

func connected(s call.DesktopState) bool { return s.Connected }
func active(s call.DesktopState) bool    { return s.Connected && s.Active }

// activeDesktop pairs a desktop, connects it and reports it active.
func (e *deviceEnv) activeDesktop() (token, id string, events *eventReader) {
	e.t.Helper()
	token, _ = e.pairSecond(store.KindDesktop)
	id = e.deviceID(token)
	conn := e.dialEvents(token, 1)
	events = readEvents(conn)
	sendEvent(e.t, conn, map[string]any{"t": "presence", "active": true, "dnd": false})
	e.waitDesktop(id, active)
	return token, id, events
}

func TestEventsRequiresHeader(t *testing.T) {
	e := newDeviceEnv(t)
	tok, _ := e.pairSecond(store.KindDesktop)
	_, resp, err := websocket.Dial(context.Background(), e.eventsURL()+"?token="+tok, nil)
	if err == nil {
		t.Fatal("connected without Authorization header")
	}
	if resp == nil || resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("dial response = %v, err %v; want 401", resp, err)
	}
}

func TestEventsRejectsUnknownProtocol(t *testing.T) {
	e := newDeviceEnv(t)
	tok, _ := e.pairSecond(store.KindDesktop)
	conn := e.dialEvents(tok, 2)
	if got := readEvents(conn).closed(t); got != devicehub.CloseBadProtocol {
		t.Fatalf("close status = %v, want 4001", got)
	}
}

func TestEventsRingsActiveDesktop(t *testing.T) {
	e := newDeviceEnv(t)
	_, _, events := e.activeDesktop()
	c := e.startShared()
	ring := events.next(t, "call.ringing")
	if ring["call_id"] != c.ID {
		t.Fatalf("ringing call_id = %v, want %s", ring["call_id"], c.ID)
	}
	if _, err := time.Parse(time.RFC3339, ring["expires_at"].(string)); err != nil {
		t.Fatalf("expires_at %v: %v", ring["expires_at"], err)
	}
	e.do("POST", "/api/v1/devices/me/calls/"+c.ID+"/accept", nil, http.StatusOK, nil)
	cancel := events.next(t, "call.cancelled")
	if cancel["call_id"] != c.ID || cancel["why"] != "answered_elsewhere" {
		t.Fatalf("cancelled = %v", cancel)
	}
}

func TestEventsInactiveDesktopJoinsLater(t *testing.T) {
	e := newDeviceEnv(t)
	tok, _ := e.pairSecond(store.KindDesktop)
	id := e.deviceID(tok)
	conn := e.dialEvents(tok, 1)
	events := readEvents(conn)
	e.waitDesktop(id, connected)
	c := e.startShared()
	e.inbox.wait(t, "incoming_call")
	sendEvent(t, conn, map[string]any{"t": "presence", "active": true, "dnd": false})
	if ring := events.next(t, "call.ringing"); ring["call_id"] != c.ID {
		t.Fatalf("ringing call_id = %v, want %s", ring["call_id"], c.ID)
	}
}

func TestDesktopAcceptStopsPhone(t *testing.T) {
	e := newDeviceEnv(t)
	tok, _, events := e.activeDesktop()
	c := e.startShared()
	events.next(t, "call.ringing")
	e.as(tok, "POST", "/api/v1/devices/me/calls/"+c.ID+"/accept", nil, http.StatusOK, nil)
	if m := e.inbox.wait(t, "cancel_call"); m.CallID != c.ID || m.Reason != "answered_elsewhere" {
		t.Fatalf("cancel push = %+v", m)
	}
}

func TestRemovedDeviceIsDisconnected(t *testing.T) {
	e := newDeviceEnv(t)
	tok, _, events := e.activeDesktop()
	e.as(tok, "DELETE", "/api/v1/devices/me", nil, http.StatusOK, nil)
	if got := events.closed(t); got != devicehub.CloseRemoved {
		t.Fatalf("close status = %v, want 4003", got)
	}
	_, resp, err := websocket.Dial(context.Background(), e.eventsURL(), &websocket.DialOptions{
		HTTPHeader: http.Header{"Authorization": {"Bearer " + tok}}})
	if err == nil || resp == nil || resp.StatusCode != http.StatusUnauthorized {
		t.Fatalf("reconnect after removal: resp %v, err %v; want 401", resp, err)
	}
}

func TestReplacedConnectionPresenceIgnored(t *testing.T) {
	e := newDeviceEnv(t)
	tok, _ := e.pairSecond(store.KindDesktop)
	id := e.deviceID(tok)
	// A is not read yet: it does not see its close frame and can still send.
	a := e.dialEvents(tok, 1)
	e.waitDesktop(id, connected)
	b := e.dialEvents(tok, 1)
	readEvents(b)
	sendEvent(t, b, map[string]any{"t": "presence", "active": true, "dnd": false})
	e.waitDesktop(id, active)

	sendEvent(t, a, map[string]any{"t": "presence", "active": false, "dnd": false})
	if got := readEvents(a).closed(t); got != devicehub.CloseReplaced {
		t.Fatalf("A close status = %v, want 4000", got)
	}
	// The old connection's handler may still be working through the presence; give it time.
	for range 20 {
		if s := e.hub.State(id); !s.Active {
			t.Fatalf("presence of replaced connection applied: %+v", s)
		}
		time.Sleep(10 * time.Millisecond)
	}
}

type nopConn struct{}

func (nopConn) SendJSON(any) error { return nil }
func (nopConn) Close(int, string)  {}

// serverConn returns the server side of a fresh WebSocket connection.
func serverConn(t *testing.T) *websocket.Conn {
	t.Helper()
	got := make(chan *websocket.Conn, 1)
	srv := httptest.NewServer(http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {
		c, err := websocket.Accept(w, r, nil)
		if err != nil {
			return
		}
		got <- c
		<-r.Context().Done()
	}))
	t.Cleanup(srv.Close)
	client, _, err := websocket.Dial(context.Background(), "ws"+strings.TrimPrefix(srv.URL, "http"), nil)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { client.CloseNow() })
	readEvents(client)
	return <-got
}

// The WebSocket library drops data frames once the close handshake has started, so the
// integration test above cannot hit the window in which the old connection's read loop already
// holds a presence message. This test drives that window directly.
func TestEventConnIgnoresPresenceAfterClose(t *testing.T) {
	hub := devicehub.New()
	old := &eventConn{conn: serverConn(t), ctx: context.Background()}
	hub.Attach("d1", old)
	hub.Attach("d1", nopConn{}) // replaces old and closes it
	hub.SetPresence("d1", true, false)
	if old.setPresence(hub, "d1", false, false) {
		t.Fatal("closed connection still applies presence")
	}
	if s := hub.State("d1"); !s.Active {
		t.Fatalf("presence of replaced connection applied: %+v", s)
	}
}

func TestEventsHelloTimeout(t *testing.T) {
	saved := eventsHelloTimeout
	eventsHelloTimeout = 100 * time.Millisecond
	t.Cleanup(func() { eventsHelloTimeout = saved })
	e := newDeviceEnv(t)
	tok, _ := e.pairSecond(store.KindDesktop)
	conn, _, err := websocket.Dial(context.Background(), e.eventsURL(), &websocket.DialOptions{
		HTTPHeader: http.Header{"Authorization": {"Bearer " + tok}}})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { conn.CloseNow() })
	if got := readEvents(conn).closed(t); got != websocket.StatusPolicyViolation {
		t.Fatalf("close status = %v, want 1008", got)
	}
}

func TestEventsFirstMessageNotHello(t *testing.T) {
	e := newDeviceEnv(t)
	tok, _ := e.pairSecond(store.KindDesktop)
	conn, _, err := websocket.Dial(context.Background(), e.eventsURL(), &websocket.DialOptions{
		HTTPHeader: http.Header{"Authorization": {"Bearer " + tok}}})
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() { conn.CloseNow() })
	sendEvent(t, conn, map[string]any{"t": "presence", "active": true, "dnd": false})
	if got := readEvents(conn).closed(t); got != websocket.StatusPolicyViolation {
		t.Fatalf("close status = %v, want 1008", got)
	}
}

// A desktop that is in "do not disturb" must not ring in the moment between hello and its first
// presence, even for a call that rings on desktops only.
func TestEventsDNDDesktopNeverRings(t *testing.T) {
	e := newDeviceEnv(t)
	e.do("DELETE", "/api/v1/devices/me", nil, http.StatusOK, nil) // no phone
	_, _, ringing := e.activeDesktop()
	c := e.startShared()
	ringing.next(t, "call.ringing")

	tok, _ := e.pairSecond(store.KindDesktop)
	id := e.deviceID(tok)
	conn := e.dialEvents(tok, 1)
	dnd := readEvents(conn)
	sendEvent(t, conn, map[string]any{"t": "presence", "active": true, "dnd": true})
	e.waitDesktop(id, func(s call.DesktopState) bool { return s.DND })
	select {
	case m := <-dnd.msgs:
		t.Fatalf("DND desktop got %v", m)
	case <-time.After(300 * time.Millisecond):
	}
	if on := c.Snapshot().RingingOn; len(on) != 1 {
		t.Fatalf("ringing_on %v", on)
	}
}

// waitDevicesEvent waits for a "devices" event on ch.
func waitDevicesEvent(t *testing.T, ch <-chan events.Event, when string) {
	t.Helper()
	deadline := time.After(5 * time.Second)
	for {
		select {
		case ev := <-ch:
			if ev.Type == "devices" {
				return
			}
		case <-deadline:
			t.Fatalf("no devices event %s", when)
		}
	}
}

func TestEventsPublishDeviceChanges(t *testing.T) {
	e := newDeviceEnv(t)
	tok, _ := e.pairSecond(store.KindDesktop)
	id := e.deviceID(tok)
	ch, cancel := e.bus.Subscribe()
	defer cancel()

	conn := e.dialEvents(tok, 1)
	readEvents(conn)
	waitDevicesEvent(t, ch, "on connect")
	sendEvent(t, conn, map[string]any{"t": "presence", "active": true, "dnd": false})
	waitDevicesEvent(t, ch, "on presence")
	e.waitDesktop(id, active)
	conn.Close(websocket.StatusNormalClosure, "")
	waitDevicesEvent(t, ch, "on disconnect")
	if e.hub.State(id).Connected {
		t.Fatal("still connected")
	}
}
