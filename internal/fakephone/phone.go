// Package fakephone simulates the Android app: pairing, UnifiedPush (Web Push) reception,
// answering and a scripted voice conversation over the audio WebSocket.
package fakephone

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"net"
	"net/http"
	"strings"
	"sync"
	"time"

	"github.com/coder/websocket"

	"github.com/johannSo/claude-call/internal/audio"
	"github.com/johannSo/claude-call/internal/speech"
)

// Phone is a simulated paired device.
type Phone struct {
	Server   string
	DeviceID string
	Token    string

	// Voice renders the user's scripted sentences.
	Voice speech.TTS
	// Script is what the user says, one entry per turn (spoken when the server starts listening).
	Script []string
	// Decline makes the phone reject incoming calls.
	Decline bool
	// IgnoreCalls lets calls ring out.
	IgnoreCalls bool
	// HangupWhenDone sends a hangup once the script is exhausted and the server listens again.
	HangupWhenDone bool
	// AnswerDelay simulates the user reaching for the phone.
	AnswerDelay time.Duration
	// Logf receives progress messages.
	Logf func(format string, args ...any)

	keys    *PushKeys
	pushSrv *http.Server
	pushURL string

	mu         sync.Mutex
	received   []float32 // assistant audio at 48 kHz
	transcript []string
	pushes     []map[string]any
	callDone   chan string // end reasons
}

func (p *Phone) logf(f string, a ...any) {
	if p.Logf != nil {
		p.Logf(f, a...)
	}
}

func postJSON(ctx context.Context, url, token string, in, out any) error {
	b, _ := json.Marshal(in)
	req, _ := http.NewRequestWithContext(ctx, http.MethodPost, url, bytes.NewReader(b))
	req.Header.Set("Content-Type", "application/json")
	if token != "" {
		req.Header.Set("Authorization", "Bearer "+token)
	}
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return err
	}
	defer resp.Body.Close()
	body, _ := io.ReadAll(resp.Body)
	if resp.StatusCode/100 != 2 {
		return fmt.Errorf("%s: %s", resp.Status, strings.TrimSpace(string(body)))
	}
	if out != nil {
		return json.Unmarshal(body, out)
	}
	return nil
}

// Pair consumes a pairing code.
func Pair(ctx context.Context, server, code, name string) (*Phone, error) {
	var out struct {
		DeviceID    string `json:"device_id"`
		DeviceToken string `json:"device_token"`
	}
	if err := postJSON(ctx, server+"/api/v1/devices/register", "", map[string]string{"code": code, "name": name}, &out); err != nil {
		return nil, err
	}
	return &Phone{Server: server, DeviceID: out.DeviceID, Token: out.DeviceToken, callDone: make(chan string, 8)}, nil
}

// ListenPush starts the local UnifiedPush endpoint on addr (e.g. 127.0.0.1:0) and registers it.
func (p *Phone) ListenPush(ctx context.Context, addr string) error {
	if p.callDone == nil {
		p.callDone = make(chan string, 8)
	}
	keys, err := NewPushKeys()
	if err != nil {
		return err
	}
	p.keys = keys
	ln, err := net.Listen("tcp", addr)
	if err != nil {
		return err
	}
	p.pushURL = "http://" + ln.Addr().String() + "/push/" + p.DeviceID
	p.pushSrv = &http.Server{Handler: http.HandlerFunc(p.handlePush)}
	go p.pushSrv.Serve(ln)
	req, _ := http.NewRequestWithContext(ctx, http.MethodPut, p.Server+"/api/v1/devices/me/push",
		strings.NewReader(fmt.Sprintf(`{"endpoint":%q,"p256dh":%q,"auth":%q}`, p.pushURL, keys.P256dh(), keys.Auth())))
	req.Header.Set("Authorization", "Bearer "+p.Token)
	req.Header.Set("Content-Type", "application/json")
	resp, err := http.DefaultClient.Do(req)
	if err != nil {
		return err
	}
	resp.Body.Close()
	if resp.StatusCode != 200 {
		return fmt.Errorf("register push: %s", resp.Status)
	}
	p.logf("push endpoint %s registered", p.pushURL)
	return nil
}

func (p *Phone) Close() {
	if p.pushSrv != nil {
		p.pushSrv.Close()
	}
}

func (p *Phone) handlePush(w http.ResponseWriter, r *http.Request) {
	body, _ := io.ReadAll(r.Body)
	if r.Header.Get("Content-Encoding") != "aes128gcm" {
		http.Error(w, "expected aes128gcm", http.StatusBadRequest)
		return
	}
	plain, err := p.keys.Decrypt(body)
	if err != nil {
		p.logf("push decrypt failed: %v", err)
		http.Error(w, err.Error(), http.StatusBadRequest)
		return
	}
	var msg map[string]any
	json.Unmarshal(plain, &msg)
	p.mu.Lock()
	p.pushes = append(p.pushes, msg)
	p.mu.Unlock()
	p.logf("push received (urgency=%s): %s", r.Header.Get("Urgency"), plain)
	w.WriteHeader(http.StatusCreated)
	if msg["type"] == "incoming_call" {
		id, _ := msg["call_id"].(string)
		go p.ring(id)
	}
}

// Pushes returns all decrypted push messages so far.
func (p *Phone) Pushes() []map[string]any {
	p.mu.Lock()
	defer p.mu.Unlock()
	return append([]map[string]any{}, p.pushes...)
}

// WaitCallEnd waits for the current call to finish and returns its end reason.
func (p *Phone) WaitCallEnd(ctx context.Context) (string, error) {
	select {
	case r := <-p.callDone:
		return r, nil
	case <-ctx.Done():
		return "", ctx.Err()
	}
}

// ReceivedAudio returns everything the server played (48 kHz).
func (p *Phone) ReceivedAudio() []float32 {
	p.mu.Lock()
	defer p.mu.Unlock()
	return append([]float32{}, p.received...)
}

// Transcript returns transcript lines the server sent to the phone ("role: text").
func (p *Phone) Transcript() []string {
	p.mu.Lock()
	defer p.mu.Unlock()
	return append([]string{}, p.transcript...)
}

func (p *Phone) ring(callID string) {
	p.logf("📞 incoming call %s", callID)
	if p.IgnoreCalls {
		return
	}
	time.Sleep(p.AnswerDelay)
	ctx := context.Background()
	base := p.Server + "/api/v1/devices/me/calls/" + callID
	if p.Decline {
		if err := postJSON(ctx, base+"/decline", p.Token, map[string]any{}, nil); err != nil {
			p.logf("decline failed: %v", err)
		}
		p.callDone <- "declined"
		return
	}
	if err := postJSON(ctx, base+"/accept", p.Token, map[string]any{}, nil); err != nil {
		p.logf("accept failed: %v", err)
		p.callDone <- "accept_failed"
		return
	}
	reason := p.talk(ctx, callID)
	p.callDone <- reason
}

func (p *Phone) talk(ctx context.Context, callID string) string {
	wsURL := "ws" + strings.TrimPrefix(p.Server, "http") + "/api/v1/devices/me/calls/" + callID + "/audio"
	conn, _, err := websocket.Dial(ctx, wsURL, &websocket.DialOptions{
		HTTPHeader: http.Header{"Authorization": {"Bearer " + p.Token}},
	})
	if err != nil {
		p.logf("ws dial: %v", err)
		return "dial_failed"
	}
	defer conn.CloseNow()
	conn.SetReadLimit(1 << 20)
	if err := conn.Write(ctx, websocket.MessageText, []byte(`{"t":"hello","codec":"opus"}`)); err != nil {
		return "hello_failed"
	}
	enc, _ := audio.NewOpusEncoder(48000)
	dec, _ := audio.NewOpusDecoder(48000)

	var (
		speakMu   sync.Mutex
		speakBuf  []float32 // pending user audio at 48k
		scriptPos int
	)
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()

	// Microphone: one 20 ms frame every 20 ms, speech or silence.
	go func() {
		t := time.NewTicker(20 * time.Millisecond)
		defer t.Stop()
		frame := make([]float32, 960)
		for {
			select {
			case <-ctx.Done():
				return
			case <-t.C:
			}
			speakMu.Lock()
			for i := range frame {
				frame[i] = 0
			}
			n := copy(frame, speakBuf)
			speakBuf = speakBuf[n:]
			speakMu.Unlock()
			pkt, err := enc.Encode(frame)
			if err != nil {
				return
			}
			wctx, wc := context.WithTimeout(ctx, 2*time.Second)
			err = conn.Write(wctx, websocket.MessageBinary, pkt)
			wc()
			if err != nil {
				return
			}
		}
	}()

	sayNext := func() {
		if scriptPos >= len(p.Script) {
			if p.HangupWhenDone {
				p.logf("script done → hanging up")
				conn.Write(ctx, websocket.MessageText, []byte(`{"t":"hangup"}`))
			}
			return
		}
		line := p.Script[scriptPos]
		scriptPos++
		go func() {
			time.Sleep(400 * time.Millisecond)
			pcm, rate, err := p.Voice.Synthesize(ctx, line, 1)
			if err != nil {
				p.logf("user tts: %v", err)
				return
			}
			p.logf("🗣  user says: %q", line)
			speakMu.Lock()
			speakBuf = append(speakBuf, audio.Resample(pcm, rate, 48000)...)
			speakMu.Unlock()
		}()
	}

	endReason := "connection_closed"
	for {
		typ, data, err := conn.Read(ctx)
		if err != nil {
			return endReason
		}
		if typ == websocket.MessageBinary {
			pcm, err := dec.Decode(data)
			if err == nil {
				p.mu.Lock()
				p.received = append(p.received, pcm...)
				p.mu.Unlock()
			}
			continue
		}
		var msg map[string]any
		json.Unmarshal(data, &msg)
		switch msg["t"] {
		case "state":
			p.logf("   state → %v", msg["s"])
			if msg["s"] == "listening" {
				sayNext()
			}
		case "transcript":
			line := fmt.Sprintf("%v: %v", msg["role"], msg["text"])
			p.mu.Lock()
			p.transcript = append(p.transcript, line)
			p.mu.Unlock()
			p.logf("   📝 %s", line)
		case "stop_playback":
			p.logf("   (playback stopped by barge-in)")
		case "bye":
			endReason, _ = msg["reason"].(string)
			p.logf("   bye: %s", endReason)
		}
	}
}

var ErrNoVoice = errors.New("fakephone: Voice is required")
