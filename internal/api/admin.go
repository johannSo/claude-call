package api

import (
	"context"
	"errors"
	"fmt"
	"net/http"
	"net/url"
	"strconv"
	"strings"
	"time"

	"github.com/johannSo/claude-call/internal/audio"
	"github.com/johannSo/claude-call/internal/call"
	"github.com/johannSo/claude-call/internal/config"
	"github.com/johannSo/claude-call/internal/devicehub"
	"github.com/johannSo/claude-call/internal/models"
	"github.com/johannSo/claude-call/internal/push"
	"github.com/johannSo/claude-call/internal/speech"
	"github.com/johannSo/claude-call/internal/store"
)

func (a *API) handleStatus(w http.ResponseWriter, r *http.Request) {
	devs, _ := a.Store.ListDevices(r.Context())
	pushOK, canRing := countDevices(devs)
	var missing []string
	for _, id := range models.Defaults {
		if !a.Models.Installed(id) {
			missing = append(missing, id)
		}
	}
	writeJSON(w, http.StatusOK, map[string]any{
		"version":            a.Version,
		"public_url":         a.Env.PublicURL,
		"mcp_url":            a.OAuth.ResourceURL(),
		"voice":              a.Voice.Status(),
		"voice_ready":        a.Voice.Ready() == nil,
		"devices":            len(devs),
		"devices_with_push":  pushOK,
		"devices_can_ring":   canRing,
		"active_calls":       a.Calls.Active(),
		"missing_models":     missing,
		"vapid_public_key":   a.Push.VAPIDPublicKey(),
		"server_time":        time.Now().Format(time.RFC3339),
		"quiet_hours_active": a.Settings.Get().Call.QuietHours.InQuietHours(time.Now()),
	})
}

// countDevices counts the phones with UnifiedPush and the devices that can ring at all:
// those phones and every desktop (it rings whenever it is connected).
func countDevices(devs []*store.Device) (withPush, canRing int) {
	for _, d := range devs {
		switch {
		case d.Kind == store.KindDesktop:
			canRing++
		case d.PushEndpoint != "" && d.PushStatus != "gone":
			withPush++
			canRing++
		}
	}
	return withPush, canRing
}

// handleEvents streams live updates as Server-Sent Events.
func (a *API) handleEvents(w http.ResponseWriter, r *http.Request) {
	fl, ok := w.(http.Flusher)
	if !ok {
		writeErr(w, http.StatusInternalServerError, "streaming unsupported")
		return
	}
	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-store")
	w.Header().Set("X-Accel-Buffering", "no")
	ch, cancel := a.Bus.Subscribe()
	defer cancel()
	fmt.Fprintf(w, "retry: 2000\n\n")
	fl.Flush()
	ping := time.NewTicker(20 * time.Second)
	defer ping.Stop()
	enc := func(v any) string {
		var sb strings.Builder
		if err := jsonEncode(&sb, v); err != nil {
			return "{}"
		}
		return strings.TrimSpace(sb.String())
	}
	for {
		select {
		case <-r.Context().Done():
			return
		case <-ping.C:
			fmt.Fprintf(w, ": ping\n\n")
			fl.Flush()
		case ev, ok := <-ch:
			if !ok {
				return
			}
			fmt.Fprintf(w, "event: %s\ndata: %s\n\n", ev.Type, enc(ev))
			fl.Flush()
		}
	}
}

func (a *API) handleGetSettings(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, http.StatusOK, a.Settings.Get())
}

func (a *API) handlePutSettings(w http.ResponseWriter, r *http.Request) {
	s := a.Settings.Get()
	if !readJSON(w, r, &s) {
		return
	}
	if err := a.Settings.Put(r.Context(), s); err != nil {
		writeErr(w, http.StatusBadRequest, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, a.Settings.Get())
}

// --- pairing & devices ---

func (a *API) handleCreatePairing(w http.ResponseWriter, r *http.Request) {
	code, exp, err := a.Store.CreatePairingCode(r.Context(), 5*time.Minute)
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	q := url.Values{"url": {a.Env.PublicURL}, "code": {code}}
	writeJSON(w, http.StatusOK, map[string]any{
		"code":       code,
		"expires_at": exp.UTC(),
		"qr_payload": "claudecall://pair?" + q.Encode(),
		"server_url": a.Env.PublicURL,
	})
}

func (a *API) handleListDevices(w http.ResponseWriter, r *http.Request) {
	devs, err := a.Store.ListDevices(r.Context())
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	type devOut struct {
		*store.Device
		PushHost string `json:"push_host,omitempty"`
		InCall   bool   `json:"in_call"`
		// Connected and Active are only set for desktops.
		Connected *bool `json:"connected,omitempty"`
		Active    *bool `json:"active,omitempty"`
	}
	out := make([]devOut, 0, len(devs))
	for _, d := range devs {
		o := devOut{Device: d}
		if u, err := url.Parse(d.PushEndpoint); err == nil {
			o.PushHost = u.Host
		}
		_, o.InCall = a.Calls.ActiveForDevice(d.ID)
		if d.Kind == store.KindDesktop {
			st := a.Hub.State(d.ID)
			o.Connected, o.Active = &st.Connected, &st.Active
		}
		out = append(out, o)
	}
	writeJSON(w, http.StatusOK, out)
}

func (a *API) handleRenameDevice(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Name string `json:"name"`
	}
	if !readJSON(w, r, &req) {
		return
	}
	name := strings.TrimSpace(req.Name)
	if name == "" || len([]rune(name)) > 60 {
		writeErr(w, http.StatusBadRequest, "Name muss 1–60 Zeichen lang sein")
		return
	}
	if err := a.Store.RenameDevice(r.Context(), r.PathValue("id"), name); err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

func (a *API) handleDeleteDevice(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	if err := a.Store.DeleteDevice(r.Context(), id); err != nil {
		writeErr(w, http.StatusNotFound, "Gerät nicht gefunden")
		return
	}
	a.Hub.Kick(id, devicehub.CloseRemoved, "removed")
	a.Calls.DeviceRemoved(id)
	a.Bus.Publish("devices", nil)
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

func (a *API) handleTestCall(w http.ResponseWriter, r *http.Request) {
	c, err := a.Calls.StartTestCall(context.WithoutCancel(r.Context()), r.PathValue("id"))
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

func (a *API) handleTestPush(w http.ResponseWriter, r *http.Request) {
	d, err := a.Store.GetDevice(r.Context(), r.PathValue("id"))
	if err != nil {
		writeErr(w, http.StatusNotFound, "Gerät nicht gefunden")
		return
	}
	if err := a.Push.Send(r.Context(), d, push.Message{Type: "test"}, time.Minute, false); err != nil {
		writeErr(w, http.StatusBadGateway, err.Error())
		return
	}
	a.Bus.Publish("devices", nil)
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

// --- calls ---

func (a *API) handleListCalls(w http.ResponseWriter, r *http.Request) {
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

func (a *API) handleActiveCalls(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, http.StatusOK, a.Calls.Active())
}

func (a *API) handleGetCall(w http.ResponseWriter, r *http.Request) {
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
	out := map[string]any{"call": rec, "transcript": lines}
	if c, ok := a.Calls.Get(id); ok {
		out["live"] = c.Snapshot()
	}
	writeJSON(w, http.StatusOK, out)
}

func (a *API) handleDeleteCall(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	if _, live := a.Calls.Get(id); live {
		writeErr(w, http.StatusConflict, "Anruf läuft noch")
		return
	}
	if err := a.Store.DeleteCall(r.Context(), id); err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

func (a *API) handleAdminHangup(w http.ResponseWriter, r *http.Request) {
	c, ok := a.Calls.Get(r.PathValue("id"))
	if !ok {
		writeErr(w, http.StatusNotFound, "Kein laufender Anruf")
		return
	}
	c.AdminHangup()
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

// --- models & voice ---

func (a *API) handleListModels(w http.ResponseWriter, r *http.Request) {
	writeJSON(w, http.StatusOK, a.Models.List())
}

func (a *API) handleDownloadModel(w http.ResponseWriter, r *http.Request) {
	if err := a.Models.Download(r.PathValue("id")); err != nil {
		writeErr(w, http.StatusBadRequest, err.Error())
		return
	}
	writeJSON(w, http.StatusAccepted, map[string]bool{"ok": true})
}

func (a *API) handleDeleteModel(w http.ResponseWriter, r *http.Request) {
	id := r.PathValue("id")
	s := a.Settings.Get()
	if id == "silero-vad" || (s.STT.Backend == "sherpa" && s.STT.Model == id) || (s.TTS.Backend == "sherpa" && s.TTS.Voice == id) {
		writeErr(w, http.StatusConflict, "Dieses Modell wird gerade benutzt")
		return
	}
	if err := a.Models.Delete(id); err != nil {
		writeErr(w, http.StatusBadRequest, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

// handleTTSPreview renders text with the current voice, or with a voice given in the request
// (so the settings page can preview before saving).
func (a *API) handleTTSPreview(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Text string              `json:"text"`
		TTS  *config.TTSSettings `json:"tts,omitempty"`
	}
	if !readJSON(w, r, &req) {
		return
	}
	text := strings.TrimSpace(req.Text)
	if text == "" {
		text = "Hallo! So klinge ich am Telefon. Soll ich dich anrufen, wenn der Build fertig ist?"
	}
	if len([]rune(text)) > 500 {
		writeErr(w, http.StatusBadRequest, "Text zu lang (max. 500 Zeichen)")
		return
	}
	ctx := r.Context()
	var pcm []float32
	var rate int
	var err error
	if req.TTS != nil {
		var t speech.TTS
		if req.TTS.Backend == "openai" {
			t = &speech.OpenAITTS{Cfg: req.TTS.OpenAI}
		} else {
			md, ok := models.Find(req.TTS.Voice)
			if !ok || !a.Models.Installed(md.ID) {
				writeErr(w, http.StatusBadRequest, "Stimme ist nicht installiert")
				return
			}
			t, err = speech.NewSherpaPiperTTS(a.Models.Path(md.ID), md.Name, req.TTS.Speaker)
			if err != nil {
				writeErr(w, http.StatusInternalServerError, err.Error())
				return
			}
		}
		defer t.Close()
		pcm, rate, err = t.Synthesize(ctx, speech.CleanForSpeech(text), req.TTS.Speed)
	} else {
		pcm, rate, err = a.Voice.Synthesize(ctx, speech.CleanForSpeech(text))
	}
	if err != nil {
		writeErr(w, http.StatusBadGateway, err.Error())
		return
	}
	w.Header().Set("Content-Type", "audio/wav")
	w.Header().Set("Cache-Control", "no-store")
	w.Write(audio.EncodeWAV(pcm, rate))
}

// --- MCP tokens & OAuth grants ---

func (a *API) handleListAPITokens(w http.ResponseWriter, r *http.Request) {
	t, err := a.Store.ListAPITokens(r.Context())
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, t)
}

func (a *API) handleCreateAPIToken(w http.ResponseWriter, r *http.Request) {
	var req struct {
		Name string `json:"name"`
	}
	if !readJSON(w, r, &req) {
		return
	}
	name := strings.TrimSpace(req.Name)
	if name == "" {
		name = "Token"
	}
	t, secret, err := a.Store.CreateAPIToken(r.Context(), name)
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusCreated, map[string]any{"token": t, "secret": secret})
}

func (a *API) handleDeleteAPIToken(w http.ResponseWriter, r *http.Request) {
	if err := a.Store.DeleteAPIToken(r.Context(), r.PathValue("id")); err != nil {
		writeErr(w, http.StatusNotFound, "Token nicht gefunden")
		return
	}
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

func (a *API) handleListGrants(w http.ResponseWriter, r *http.Request) {
	g, err := a.Store.ListGrants(r.Context())
	if err != nil {
		writeErr(w, http.StatusInternalServerError, err.Error())
		return
	}
	writeJSON(w, http.StatusOK, g)
}

func (a *API) handleRevokeGrant(w http.ResponseWriter, r *http.Request) {
	if err := a.Store.RevokeGrant(r.Context(), r.PathValue("id")); err != nil {
		writeErr(w, http.StatusNotFound, "Verbindung nicht gefunden")
		return
	}
	writeJSON(w, http.StatusOK, map[string]bool{"ok": true})
}

func (a *API) handleConsentInfo(w http.ResponseWriter, r *http.Request) {
	info, err := a.OAuth.Consent(r.Context(), r.PathValue("id"))
	if err != nil {
		writeErr(w, http.StatusNotFound, "Anfrage abgelaufen oder unbekannt. Bitte im MCP-Client neu verbinden.")
		return
	}
	writeJSON(w, http.StatusOK, info)
}

func (a *API) handleConsentDecide(approve bool) http.HandlerFunc {
	return func(w http.ResponseWriter, r *http.Request) {
		to, err := a.OAuth.Decide(r.Context(), r.PathValue("id"), approve)
		if err != nil {
			writeErr(w, http.StatusNotFound, "Anfrage abgelaufen oder unbekannt")
			return
		}
		writeJSON(w, http.StatusOK, map[string]string{"redirect_to": to})
	}
}
