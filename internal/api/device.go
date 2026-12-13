package api

import (
	"context"
	"encoding/json"
	"errors"
	"io"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"sync"
	"time"

	"github.com/coder/websocket"

	"github.com/johannSo/claude-call/internal/call"
	"github.com/johannSo/claude-call/internal/devicehub"
	"github.com/johannSo/claude-call/internal/push"
	"github.com/johannSo/claude-call/internal/store"
)

func jsonEncode(w io.Writer, v any) error { return json.NewEncoder(w).Encode(v) }

func (a *API) handleRegisterDevice(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Code string `json:"code"`
		Name string `json:"name"`
		Kind string `json:"kind"`
	}
	if !readJSON(w, r, &req) {
		return
	}
	kind := req.Kind
	if kind == "" {
		kind = store.KindAndroid
	}
	if kind != store.KindAndroid && kind != store.KindDesktop {
		writeErr(w, http.StatusBadRequest, "Unbekannte Geräteart")
		return
	}
	name := strings.TrimSpace(req.Name)
	if len([]rune(name)) > 60 {
		name = string([]rune(name)[:60])
	}
	d, tok, err := a.Store.RegisterDevice(r.Context(), strings.TrimSpace(req.Code), name, kind)
	if err != nil {
		writeErr(w, http.StatusUnauthorized, "Kopplungscode ungültig oder abgelaufen")
		return
	}
	a.Log.Info("device paired", "device", d.ID, "name", d.Name)
	a.Bus.Publish("devices", map[string]string{"paired": d.ID})
	writeJSON(w, http.StatusCreated, map[string]any{
		"device_id":        d.ID,
		"kind":             d.Kind,
		"device_token":     tok,
		"name":             d.Name,
		"vapid_public_key": a.Push.VAPIDPublicKey(),
		"server_url":       a.Env.PublicURL,
	})
}

func (a *API) handleDeviceMe(w http.ResponseWriter, r *http.Request, d *store.Device) {
	writeJSON(w, http.StatusOK, d)
}

func (a *API) handleVAPIDKey(w http.ResponseWriter, r *http.Request, d *store.Device) {
	writeJSON(w, http.StatusOK, map[string]string{"vapid_public_key": a.Push.VAPIDPublicKey()})
}

func (a *API) handleDevicePush(w http.ResponseWriter, r *http.Request, d *store.Device) {
	var req struct {
		Endpoint string `json:"endpoint"`
		P256dh   string `json:"p256dh"`
		Auth     string `json:"auth"`
	}
	if !readJSON(w, r, &req) {
		return
	}
	u, err := url.Parse(req.Endpoint)
	if err != nil || (u.Scheme != "https" && u.Scheme != "http") || u.Host == "" {
		writeErr(w, http.StatusBadRequest, "Ungültiger Endpunkt")
		return
	}
	if req.P256dh == "" || req.Auth == "" {
		writeErr(w, http.StatusBadRequest, "p256dh und auth sind Pflicht (UnifiedPush mit Web-Push-Verschlüsselung)")
		return
	}
	if err := a.Store.SetDevicePush(r.Context(), d.ID, req.Endpoint, req.P256dh, req.Auth); err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	a.Log.Info("push endpoint registered", "device", d.ID, "host", u.Host)
	a.Bus.Publish("devices", nil)
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

func (a *API) handleDeviceUnpair(w http.ResponseWriter, r *http.Request, d *store.Device) {
	if err := a.Store.DeleteDevice(r.Context(), d.ID); err != nil {
		writeErr(w, http.StatusNotFound, "Gerät nicht gefunden")
		return
	}
	a.Hub.Kick(d.ID, devicehub.CloseRemoved, "removed")
	a.Calls.DeviceRemoved(d.ID)
	a.Bus.Publish("devices", nil)
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

func (a *API) handleDeviceActiveCall(w http.ResponseWriter, r *http.Request, d *store.Device) {
	c, ok := a.Calls.ActiveForDevice(d.ID)
	if !ok {
		writeJSON(w, http.StatusOK, map[string]any{"call": nil})
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"call": c.Snapshot()})
}

// handleDeviceTestPush sends a test push to the calling device, so the app can check the
// whole push path right after registering its endpoint.
func (a *API) handleDeviceTestPush(w http.ResponseWriter, r *http.Request, d *store.Device) {
	if err := a.Push.Send(r.Context(), d, push.Message{Type: "test"}, time.Minute, false); err != nil {
		a.Bus.Publish("devices", nil)
		writeErr(w, http.StatusBadGateway, err.Error())
		return
	}
	a.Bus.Publish("devices", nil)
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

// handleDeviceTestCall rings the calling device with the echo bot.
func (a *API) handleDeviceTestCall(w http.ResponseWriter, r *http.Request, d *store.Device) {
	c, err := a.Calls.StartTestCall(context.WithoutCancel(r.Context()), d.ID)
	if err != nil {
		code := http.StatusBadRequest
		if errors.Is(err, call.ErrBusy) {
			code = http.StatusConflict
		}
		writeErr(w, code, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, c.Snapshot())
}

func (a *API) handleDeviceListCalls(w http.ResponseWriter, r *http.Request, d *store.Device) {
	limit, _ := strconv.Atoi(r.URL.Query().Get("limit"))
	offset, _ := strconv.Atoi(r.URL.Query().Get("offset"))
	if limit <= 0 || limit > 200 {
		limit = 50
	}
	calls, total, err := a.Store.ListCalls(r.Context(), limit, max(0, offset))
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"calls": calls, "total": total})
}

// handleDeviceGetCall returns a call with its transcript.
func (a *API) handleDeviceGetCall(w http.ResponseWriter, r *http.Request, d *store.Device) {
	id := r.PathValue("id")
	rec, err := a.Store.GetCall(r.Context(), id)
	if err != nil {
		writeErr(w, http.StatusNotFound, "Anruf nicht gefunden")
		return
	}
	lines, err := a.Store.Transcript(r.Context(), id)
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]any{"call": rec, "transcript": lines})
}

func (a *API) deviceCall(w http.ResponseWriter, r *http.Request, d *store.Device) (*call.Call, bool) {
	c, ok := a.Calls.Get(r.PathValue("id"))
	if !ok || !c.Involves(d.ID) {
		writeErr(w, http.StatusNotFound, "Anruf nicht gefunden oder bereits beendet")
		return nil, false
	}
	return c, true
}

func (a *API) handleDeviceAccept(w http.ResponseWriter, r *http.Request, d *store.Device) {
	c, ok := a.deviceCall(w, r, d)
	if !ok {
		return
	}
	switch err := c.AcceptBy(d.ID); {
	case errors.Is(err, call.ErrAnsweredElsewhere):
		writeErr(w, http.StatusConflict, err.Error())
		return
	case errors.Is(err, call.ErrCallNotActive):
		writeErr(w, http.StatusGone, "Anruf ist bereits beendet")
		return
	case err != nil:
		writeErr(w, http.StatusNotFound, "Anruf nicht gefunden oder bereits beendet")
		return
	}
	writeJSON(w, http.StatusOK, c.Snapshot())
}

func (a *API) handleDeviceDecline(w http.ResponseWriter, r *http.Request, d *store.Device) {
	c, ok := a.deviceCall(w, r, d)
	if !ok {
		return
	}
	switch err := c.DeclineBy(d.ID); {
	case errors.Is(err, call.ErrNotRinging):
		writeErr(w, http.StatusConflict, err.Error())
		return
	case err != nil:
		writeErr(w, http.StatusNotFound, "Anruf nicht gefunden oder bereits beendet")
		return
	}
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

func (a *API) handleDeviceHangup(w http.ResponseWriter, r *http.Request, d *store.Device) {
	c, ok := a.deviceCall(w, r, d)
	if !ok {
		return
	}
	if c.AnsweredBy() != d.ID {
		writeErr(w, http.StatusConflict, "Nur das annehmende Gerät kann auflegen")
		return
	}
	c.UserHangup()
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

// wsTransport adapts a WebSocket to call.Transport.
type wsTransport struct {
	conn *websocket.Conn
	ctx  context.Context
	mu   sync.Mutex
}

func (t *wsTransport) SendBinary(b []byte) error {
	ctx, cancel := context.WithTimeout(t.ctx, 5*time.Second)
	defer cancel()
	return t.conn.Write(ctx, websocket.MessageBinary, b)
}

func (t *wsTransport) SendJSON(v any) error {
	b, err := json.Marshal(v)
	if err != nil {
		return err
	}
	ctx, cancel := context.WithTimeout(t.ctx, 5*time.Second)
	defer cancel()
	return t.conn.Write(ctx, websocket.MessageText, b)
}

func (t *wsTransport) Close(reason string) {
	t.conn.Close(websocket.StatusNormalClosure, reason)
}

// handleAudio upgrades to the call's audio WebSocket.
// Protocol: first message from the phone is {"t":"hello","codec":"opus"|"pcm16"};
// afterwards binary frames are 20 ms audio, text frames JSON control messages.
func (a *API) handleAudio(w http.ResponseWriter, r *http.Request, d *store.Device) {
	c, ok := a.deviceCall(w, r, d)
	if !ok {
		return
	}
	// Answering is exclusive: claim the call before the upgrade so a second device gets a plain HTTP status.
	switch err := c.AcceptBy(d.ID); {
	case errors.Is(err, call.ErrAnsweredElsewhere):
		writeErr(w, http.StatusConflict, err.Error())
		return
	case errors.Is(err, call.ErrCallNotActive):
		writeErr(w, http.StatusGone, "Anruf ist bereits beendet")
		return
	case err != nil:
		writeErr(w, http.StatusNotFound, "Anruf nicht gefunden oder bereits beendet")
		return
	}
	conn, err := websocket.Accept(w, r, &websocket.AcceptOptions{InsecureSkipVerify: true}) // auth is the device token
	if err != nil {
		return
	}
	conn.SetReadLimit(64 << 10)
	ctx, cancel := context.WithCancel(context.WithoutCancel(r.Context()))
	defer cancel()

	helloCtx, helloCancel := context.WithTimeout(ctx, 10*time.Second)
	typ, data, err := conn.Read(helloCtx)
	helloCancel()
	if err != nil || typ != websocket.MessageText {
		conn.Close(websocket.StatusPolicyViolation, "expected hello")
		return
	}
	var hello struct {
		T     string `json:"t"`
		Codec string `json:"codec"`
	}
	if json.Unmarshal(data, &hello) != nil || hello.T != "hello" {
		conn.Close(websocket.StatusPolicyViolation, "expected hello")
		return
	}
	if hello.Codec == "" {
		hello.Codec = call.CodecOpus
	}
	tr := &wsTransport{conn: conn, ctx: ctx}
	media, err := c.Attach(tr, hello.Codec, d.ID)
	if err != nil {
		conn.Close(websocket.StatusPolicyViolation, err.Error())
		return
	}
	defer media.Detach()

	// Keep NATs and proxies from dropping an idle connection.
	go func() {
		t := time.NewTicker(10 * time.Second)
		defer t.Stop()
		for {
			select {
			case <-ctx.Done():
				return
			case <-t.C:
				pctx, pc := context.WithTimeout(ctx, 5*time.Second)
				err := conn.Ping(pctx)
				pc()
				if err != nil {
					cancel()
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
		switch typ {
		case websocket.MessageBinary:
			if err := media.HandleAudio(data); err != nil {
				a.Log.Warn("bad audio frame", "call", c.ID, "err", err)
			}
		case websocket.MessageText:
			var msg map[string]any
			if json.Unmarshal(data, &msg) == nil {
				media.HandleControl(msg)
			}
		}
	}
}
