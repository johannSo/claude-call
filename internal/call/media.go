package call

import (
	"context"
	"errors"
	"fmt"
	"sync"
	"sync/atomic"
	"time"
	"unicode/utf8"

	"github.com/johannSo/claude-call/internal/audio"
	"github.com/johannSo/claude-call/internal/speech"
)

// Transport is the phone's audio connection (a WebSocket in production).
type Transport interface {
	SendBinary(b []byte) error
	SendJSON(v any) error
	Close(reason string)
}

const (
	CodecOpus  = "opus"  // 48 kHz mono, 20 ms frames, both directions
	CodecPCM16 = "pcm16" // 16 kHz mono s16le, 20 ms frames, both directions
)

// playbackLead is how far ahead of real time audio is sent (client jitter buffer).
const playbackLead = 120 * time.Millisecond

// Media is one attached audio connection of a call.
type Media struct {
	c     *Call
	tr    Transport
	codec string

	dec   *audio.OpusDecoder
	enc   *audio.OpusEncoder
	vadMu sync.Mutex // guards vad against Close while the reader feeds it
	vad   speech.VAD

	sendMu   sync.Mutex
	segs     chan []float32
	speaking atomic.Bool  // VAD says the user is talking
	inflight atomic.Int32 // segments waiting for STT
	resetVAD atomic.Bool
	muted    atomic.Bool
	done     chan struct{}
	once     sync.Once
}

var ErrCallNotActive = errors.New("call is not active")

// Attach connects deviceID's audio transport to a call and answers it on that device if it
// is still ringing. The previous connection (if any) is replaced. Only the answering device
// may attach.
func (c *Call) Attach(tr Transport, codec, deviceID string) (*Media, error) {
	if codec != CodecOpus && codec != CodecPCM16 {
		return nil, fmt.Errorf("unsupported codec %q", codec)
	}
	if err := c.AcceptBy(deviceID); err != nil {
		return nil, err
	}
	if c.Status() != StatusActive {
		return nil, ErrCallNotActive
	}
	vad, err := c.m.voice.NewVAD(c.cfg.SilenceMs)
	if err != nil {
		return nil, err
	}
	m := &Media{c: c, tr: tr, codec: codec, vad: vad, segs: make(chan []float32, 16), done: make(chan struct{})}
	if codec == CodecOpus {
		if m.dec, err = audio.NewOpusDecoder(16000); err != nil {
			return nil, err
		}
		if m.enc, err = audio.NewOpusEncoder(48000); err != nil {
			return nil, err
		}
	}
	c.mu.Lock()
	old := c.media
	c.media = m
	phase := c.phase
	c.mu.Unlock()
	if old != nil {
		old.close()
	}
	select {
	case c.mediaUp <- struct{}{}:
	default:
	}
	go m.sttWorker()
	m.sendJSON(map[string]any{"t": "hello", "call_id": c.ID, "reason": c.Reason,
		"agent": c.Agent.ID, "agent_name": c.Agent.Name, "codec": codec, "rate": m.outRate()})
	if phase != PhaseNone {
		m.sendJSON(map[string]any{"t": "state", "s": string(phase)})
	}
	c.m.publishCall(c)
	c.m.log.Info("audio attached", "call", c.ID, "codec", codec)
	return m, nil
}

// Detach is called when the transport goes away. The call survives for a reconnect grace period.
func (m *Media) Detach() {
	c := m.c
	c.mu.Lock()
	if c.media == m {
		c.media = nil
		c.detachedAt = time.Now()
		if c.stopPlayback != nil {
			c.stopPlayback()
		}
	}
	c.mu.Unlock()
	m.close()
	c.m.publishCall(c)
}

func (m *Media) close() {
	m.once.Do(func() {
		close(m.done)
		m.tr.Close("closed")
		m.vadMu.Lock()
		m.vad.Close()
		m.vad = nil
		m.vadMu.Unlock()
	})
}

func (m *Media) outRate() int {
	if m.codec == CodecOpus {
		return 48000
	}
	return 16000
}

func (m *Media) sendJSON(v any) {
	m.sendMu.Lock()
	defer m.sendMu.Unlock()
	select {
	case <-m.done:
		return
	default:
	}
	m.tr.SendJSON(v)
}

func (m *Media) sendBinary(b []byte) error {
	m.sendMu.Lock()
	defer m.sendMu.Unlock()
	select {
	case <-m.done:
		return errors.New("media closed")
	default:
	}
	return m.tr.SendBinary(b)
}

func (m *Media) userBusy() bool {
	return m.speaking.Load() || m.inflight.Load() > 0
}

// requestVADReset asks the reader goroutine to drop VAD state (used when barge-in is off).
func (m *Media) requestVADReset(on bool) {
	if on {
		m.resetVAD.Store(true)
	}
}

// HandleControl processes a JSON control message from the phone.
func (m *Media) HandleControl(msg map[string]any) {
	switch msg["t"] {
	case "hangup":
		m.c.UserHangup()
	case "mute":
		on, _ := msg["on"].(bool)
		m.muted.Store(on)
		if on {
			m.resetVAD.Store(true)
		}
	case "ping":
		m.sendJSON(map[string]any{"t": "pong"})
	}
}

// HandleAudio processes one binary frame from the phone.
func (m *Media) HandleAudio(frame []byte) error {
	var pcm []float32
	if m.codec == CodecOpus {
		var err error
		if pcm, err = m.dec.Decode(frame); err != nil {
			return err
		}
	} else {
		pcm = audio.PCM16ToFloat(frame)
	}
	if m.muted.Load() {
		return nil
	}
	if !m.c.cfg.BargeIn && m.c.currentPhase() == PhaseSpeaking {
		return nil // ignore everything (incl. echo) while we talk
	}
	m.vadMu.Lock()
	if m.vad == nil {
		m.vadMu.Unlock()
		return nil
	}
	if m.resetVAD.Swap(false) {
		m.vad.Reset()
		m.speaking.Store(false)
	}
	evs := m.vad.Feed(pcm)
	m.vadMu.Unlock()
	for _, ev := range evs {
		switch ev.Kind {
		case speech.SpeechStart:
			m.c.m.log.Debug("vad speech start", "call", m.c.ID, "phase", m.c.currentPhase())
			m.speaking.Store(true)
			m.c.onSpeechStart()
		case speech.SpeechEnd:
			m.c.m.log.Debug("vad speech end", "call", m.c.ID, "ms", audio.DurationMs(len(ev.Samples), 16000))
			m.inflight.Add(1)
			m.speaking.Store(false)
			select {
			case m.segs <- ev.Samples:
			case <-m.done:
				m.inflight.Add(-1)
			}
		}
	}
	return nil
}

func (m *Media) sttWorker() {
	for {
		var seg []float32
		select {
		case seg = <-m.segs:
		case <-m.done:
			return
		}
		t0 := time.Now()
		text, err := m.c.m.voice.Transcribe(context.Background(), seg, 16000)
		if err != nil {
			m.c.m.log.Error("stt failed", "call", m.c.ID, "err", err)
		} else {
			m.c.m.log.Debug("stt", "ms", time.Since(t0).Milliseconds(), "audio_ms", audio.DurationMs(len(seg), 16000), "text", text)
		}
		// Decrement before delivering so a listener never sees "busy" for an already delivered segment.
		m.inflight.Add(-1)
		if err == nil && utf8.RuneCountInString(text) >= 2 {
			m.c.deliver(text)
		}
	}
}

// play streams pcm (at outRate) paced in real time. It returns how many ms were
// (probably) heard and the total duration. It stops early when ctx is cancelled.
func (m *Media) play(ctx context.Context, pcm []float32) (playedMs, totalMs int) {
	rate := m.outRate()
	frame := rate / 50
	totalMs = audio.DurationMs(len(pcm), rate)
	start := time.Now()
	elapsed := func() int {
		ms := int(time.Since(start).Milliseconds())
		return min(ms, totalMs)
	}
	for i, off := 0, 0; off < len(pcm); i, off = i+1, off+frame {
		chunk := make([]float32, frame)
		copy(chunk, pcm[off:min(off+frame, len(pcm))])
		due := start.Add(time.Duration(i)*20*time.Millisecond - playbackLead)
		if d := time.Until(due); d > 0 {
			select {
			case <-time.After(d):
			case <-ctx.Done():
				return elapsed(), totalMs
			case <-m.done:
				return elapsed(), totalMs
			}
		}
		if ctx.Err() != nil {
			return elapsed(), totalMs
		}
		var b []byte
		if m.enc != nil {
			var err error
			if b, err = m.enc.Encode(chunk); err != nil {
				return elapsed(), totalMs
			}
		} else {
			b = audio.FloatToPCM16(chunk)
		}
		if err := m.sendBinary(b); err != nil {
			return elapsed(), totalMs
		}
	}
	// Wait until the phone has actually played the tail.
	end := start.Add(time.Duration(totalMs) * time.Millisecond)
	select {
	case <-time.After(time.Until(end)):
	case <-ctx.Done():
	case <-m.done:
	}
	return elapsed(), totalMs
}
