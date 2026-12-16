package call

import (
	"context"
	"sort"
	"strings"
	"sync"
	"time"

	"github.com/johannSo/claude-call/internal/agent"
	"github.com/johannSo/claude-call/internal/audio"
	"github.com/johannSo/claude-call/internal/config"
	"github.com/johannSo/claude-call/internal/speech"
	"github.com/johannSo/claude-call/internal/store"
)

type Status string

const (
	StatusRinging Status = "ringing"
	StatusActive  Status = "active"
	StatusEnded   Status = "ended"
)

type Phase string

const (
	PhaseNone      Phase = ""
	PhaseSpeaking  Phase = "speaking"
	PhaseListening Phase = "listening"
	PhaseThinking  Phase = "thinking"
)

// Turn statuses returned to tools.
const (
	TurnOK             = "ok"
	TurnSilence        = "silence"
	TurnUserSpokeFirst = "user_spoke_first"
	TurnUserHungUp     = "user_hung_up"
	TurnCallEnded      = "call_ended"
)

// Turn is the result of one speak-then-listen round.
type Turn struct {
	Status      string `json:"status"`
	UserSaid    string `json:"user_said"`
	Spoken      bool   `json:"spoken"`
	Interrupted bool   `json:"interrupted,omitempty"`
	HeardUntil  string `json:"heard_until,omitempty"`
	EndReason   string `json:"end_reason,omitempty"`
}

// Snapshot is a JSON view of a live call.
type Snapshot struct {
	ID             string     `json:"id"`
	Reason         string     `json:"reason"`
	Source         string     `json:"source"`
	ClientName     string     `json:"client_name,omitempty"`
	Agent          string     `json:"agent"`      // ID of the harness that calls, see package agent
	AgentName      string     `json:"agent_name"` // its name as shown to the user
	Status         Status     `json:"status"`
	Phase          Phase      `json:"phase"`
	EndReason      string     `json:"end_reason,omitempty"`
	Connected      bool       `json:"connected"`
	CreatedAt      time.Time  `json:"created_at"`
	AnsweredAt     *time.Time `json:"answered_at"`
	RingingOn      []string   `json:"ringing_on"` // names of the target devices while ringing
	AnsweredBy     string     `json:"answered_by,omitempty"`
	AnsweredByName string     `json:"answered_by_name,omitempty"`
}

type utterance struct {
	text string
	at   time.Time
}

type Call struct {
	ID         string
	TargetID   string // the one device asked for when starting, or empty
	Reason     string
	Source     string
	ClientName string
	Agent      agent.Agent
	CreatedAt  time.Time

	m   *Manager
	cfg config.CallSettings

	op sync.Mutex // serializes SpeakAndListen / Hangup

	mu           sync.Mutex
	status       Status
	targets      map[string]*store.Device // devices the call rings on, by ID
	unreached    []*store.Device          // targets whose ring failed; they may ring anyway and get the cancellation
	answeredBy   *store.Device
	stopWhy      string // the cancellation the targets got when the call stopped ringing
	stopOrigin   string // the device that stopped it ringing (got no cancellation), or ""
	phase        Phase
	endReason    string
	answeredAt   *time.Time
	media        *Media
	detachedAt   time.Time
	lastActivity time.Time
	stopPlayback context.CancelFunc

	answered chan struct{}
	ended    chan struct{}
	utter    chan utterance
	mediaUp  chan struct{} // signalled whenever media attaches
}

func newCall(m *Manager, id, targetID string, targets []*store.Device, reason, source, client string, ag agent.Agent, cfg config.CallSettings) *Call {
	byID := make(map[string]*store.Device, len(targets))
	for _, d := range targets {
		byID[d.ID] = d
	}
	return &Call{
		ID: id, TargetID: targetID, Reason: reason, Source: source, ClientName: client, Agent: ag,
		CreatedAt: time.Now().UTC(), m: m, cfg: cfg,
		status: StatusRinging, targets: byID, lastActivity: time.Now(),
		answered: make(chan struct{}), ended: make(chan struct{}),
		utter: make(chan utterance, 32), mediaUp: make(chan struct{}, 1),
	}
}

func (c *Call) Snapshot() Snapshot {
	c.mu.Lock()
	defer c.mu.Unlock()
	s := Snapshot{ID: c.ID, Reason: c.Reason, Source: c.Source,
		ClientName: c.ClientName, Agent: c.Agent.ID, AgentName: c.Agent.Name, Status: c.status, Phase: c.phase, EndReason: c.endReason,
		Connected: c.media != nil, CreatedAt: c.CreatedAt, AnsweredAt: c.answeredAt, RingingOn: []string{}}
	if c.status == StatusRinging {
		for _, d := range c.targets {
			s.RingingOn = append(s.RingingOn, d.Name)
		}
		sort.Strings(s.RingingOn)
	}
	if c.answeredBy != nil {
		s.AnsweredBy, s.AnsweredByName = c.answeredBy.ID, c.answeredBy.Name
	}
	return s
}

// Involves reports whether deviceID is a target of the call or has answered it.
func (c *Call) Involves(deviceID string) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.involves(deviceID)
}

func (c *Call) involves(deviceID string) bool {
	_, ok := c.targets[deviceID]
	return ok || c.answeredByLocked(deviceID)
}

func (c *Call) answeredByLocked(deviceID string) bool {
	return c.answeredBy != nil && c.answeredBy.ID == deviceID
}

// heldBy reports whether the call rings on deviceID or deviceID answered it. Unlike Involves,
// a target that lost the race no longer holds the call.
func (c *Call) heldBy(deviceID string) bool {
	c.mu.Lock()
	defer c.mu.Unlock()
	_, target := c.targets[deviceID]
	return (c.status == StatusRinging && target) || (c.status != StatusEnded && c.answeredByLocked(deviceID))
}

// ringsOnPhoneLocked reports whether a phone is among the targets. c.mu must be held.
func (c *Call) ringsOnPhoneLocked() bool {
	for _, d := range c.targets {
		if d.Kind != store.KindDesktop {
			return true
		}
	}
	return false
}

// expiresAt is when the call stops ringing.
func (c *Call) expiresAt() time.Time {
	return c.CreatedAt.Add(time.Duration(c.cfg.RingTimeoutSec) * time.Second)
}

// ringingEvent is the event that makes a desktop ring.
func (c *Call) ringingEvent() map[string]any {
	return map[string]any{"t": "call.ringing", "call_id": c.ID, "reason": c.Reason,
		"agent": c.Agent.ID, "agent_name": c.Agent.Name,
		"expires_at": c.expiresAt().Format(time.RFC3339)}
}

// resendCancel repeats the cancellation for devs if the call no longer rings: a ring still
// on its way can arrive after the cancellation. The device that stopped the ringing is skipped.
func (c *Call) resendCancel(devs []*store.Device) {
	c.mu.Lock()
	why, origin := c.stopWhy, c.stopOrigin
	c.mu.Unlock()
	if why == "" {
		return
	}
	var to []*store.Device
	for _, d := range devs {
		if d.ID != origin {
			to = append(to, d)
		}
	}
	c.m.cancelOn(to, c.ID, why)
}

// AnsweredBy returns the ID of the device that answered, or "".
func (c *Call) AnsweredBy() string {
	c.mu.Lock()
	defer c.mu.Unlock()
	if c.answeredBy == nil {
		return ""
	}
	return c.answeredBy.ID
}

// othersLocked returns the targets except deviceID. c.mu must be held.
func (c *Call) othersLocked(deviceID string) []*store.Device {
	var out []*store.Device
	for id, d := range c.targets {
		if id != deviceID {
			out = append(out, d)
		}
	}
	return out
}

// toCancelLocked returns the devices that must stop ringing when the call stops ringing because
// of deviceID: the other targets and the unreached devices. c.mu must be held.
func (c *Call) toCancelLocked(deviceID string) []*store.Device {
	out := c.othersLocked(deviceID)
	for _, d := range c.unreached {
		if d.ID != deviceID {
			out = append(out, d)
		}
	}
	return out
}

// isUnreachedLocked reports whether ringing deviceID failed. c.mu must be held.
func (c *Call) isUnreachedLocked(deviceID string) bool {
	for _, d := range c.unreached {
		if d.ID == deviceID {
			return true
		}
	}
	return false
}

// forgetUnreachedLocked drops deviceID from the unreached devices. c.mu must be held.
func (c *Call) forgetUnreachedLocked(deviceID string) {
	kept := c.unreached[:0]
	for _, d := range c.unreached {
		if d.ID != deviceID {
			kept = append(kept, d)
		}
	}
	c.unreached = kept
}

func (c *Call) Status() Status {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.status
}

func (c *Call) Ended() <-chan struct{} { return c.ended }

func (c *Call) EndReason() string {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.endReason
}

func (c *Call) currentPhase() Phase {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.phase
}

func (c *Call) setPhase(p Phase) {
	c.mu.Lock()
	if c.status == StatusEnded || c.phase == p {
		c.mu.Unlock()
		return
	}
	c.phase = p
	if p == PhaseThinking {
		c.lastActivity = time.Now()
	}
	med := c.media
	c.mu.Unlock()
	if med != nil {
		med.sendJSON(map[string]any{"t": "state", "s": string(p)})
	}
	c.m.publishCall(c)
}

func (c *Call) currentMedia() *Media {
	c.mu.Lock()
	defer c.mu.Unlock()
	return c.media
}

// AcceptBy answers the call on deviceID (from the app's accept button or its audio connect).
// The first target device wins; repeating it from the same device is fine.
func (c *Call) AcceptBy(deviceID string) error {
	c.mu.Lock()
	if !c.involves(deviceID) {
		c.mu.Unlock()
		return ErrNotFound
	}
	switch {
	case c.status == StatusEnded:
		c.mu.Unlock()
		return ErrCallNotActive
	case c.answeredBy != nil:
		same := c.answeredByLocked(deviceID)
		c.mu.Unlock()
		if same {
			return nil
		}
		return ErrAnsweredElsewhere
	}
	dev := c.targets[deviceID]
	c.status = StatusActive
	c.answeredBy = dev
	c.stopWhy, c.stopOrigin = "answered_elsewhere", deviceID
	n := time.Now().UTC()
	c.answeredAt = &n
	c.detachedAt = time.Now() // grace period for the audio connection starts now
	others := c.toCancelLocked(deviceID)
	close(c.answered)
	c.mu.Unlock()

	c.m.st.MarkCallAnswered(context.Background(), c.ID, deviceID)
	c.m.log.Info("call answered", "call", c.ID, "device", dev.Name)
	c.m.cancelOn(others, c.ID, "answered_elsewhere")
	c.m.publishCall(c)
	return nil
}

// DeclineBy ends the ringing call because deviceID declined it.
func (c *Call) DeclineBy(deviceID string) error {
	if !c.Involves(deviceID) {
		return ErrNotFound
	}
	if !c.finish("declined", deviceID, true) {
		return ErrNotRinging
	}
	return nil
}

func (c *Call) UserHangup() { c.end("user_hung_up") }
func (c *Call) AdminHangup() {
	c.end("admin_hung_up")
}

// WaitAnswered blocks until the call is answered or ends. Returns "answered", "declined", "no_answer" or another end reason.
func (c *Call) WaitAnswered(ctx context.Context) string {
	select {
	case <-c.answered:
		return "answered"
	case <-c.ended:
		select {
		case <-c.answered:
			// answered, then ended quickly
		default:
		}
		return c.EndReason()
	case <-ctx.Done():
		return "cancelled"
	}
}

// cancelWhy maps an end reason to the "why" the other devices get.
func cancelWhy(endReason string) string {
	switch endReason {
	case "declined":
		return "declined"
	case "no_answer":
		return "timeout"
	default:
		return "caller_hung_up"
	}
}

// end terminates the call exactly once.
func (c *Call) end(reason string) { c.endFrom(reason, "") }

// endFrom terminates the call exactly once. originDeviceID (may be empty) is the device
// that caused the end; it gets no cancellation.
func (c *Call) endFrom(reason, originDeviceID string) { c.finish(reason, originDeviceID, false) }

// finish ends the call unless it already ended (or, with onlyRinging, is no longer ringing).
// It reports whether it ended the call.
func (c *Call) finish(reason, originDeviceID string, onlyRinging bool) bool {
	c.mu.Lock()
	if c.status == StatusEnded || (onlyRinging && c.status != StatusRinging) {
		c.mu.Unlock()
		return false
	}
	var cancel []*store.Device
	if c.status == StatusRinging {
		cancel = c.toCancelLocked(originDeviceID)
		c.stopWhy, c.stopOrigin = cancelWhy(reason), originDeviceID
	}
	c.status = StatusEnded
	c.endReason = reason
	c.phase = PhaseNone
	if c.stopPlayback != nil {
		c.stopPlayback()
	}
	med := c.media
	c.media = nil
	c.mu.Unlock()
	if med != nil {
		med.sendJSON(map[string]any{"t": "bye", "reason": reason})
		med.close()
	}
	c.m.forget(c) // before signalling, so waiters see a consistent state
	close(c.ended)

	ctx := context.Background()
	c.m.st.MarkCallEnded(ctx, c.ID, reason)
	c.m.publishCall(c)
	c.m.log.Info("call ended", "call", c.ID, "reason", reason)
	c.m.cancelOn(cancel, c.ID, cancelWhy(reason)) // stop the other devices ringing
	return true
}

// watchdog enforces ring timeout, lost connections and orphaned calls (Claude never came back).
func (c *Call) watchdog() {
	tick := time.NewTicker(500 * time.Millisecond)
	defer tick.Stop()
	ring := time.Duration(c.cfg.RingTimeoutSec) * time.Second
	orphan := time.Duration(c.cfg.OrphanTimeoutSec) * time.Second
	const reconnectGrace = 15 * time.Second
	for {
		select {
		case <-c.ended:
			return
		case <-tick.C:
		}
		c.mu.Lock()
		st, ph, med := c.status, c.phase, c.media
		created, detached, last := c.CreatedAt, c.detachedAt, c.lastActivity
		c.mu.Unlock()
		switch {
		case st == StatusRinging && time.Since(created) > ring:
			c.end("no_answer")
		case st == StatusActive && med == nil && time.Since(detached) > reconnectGrace:
			c.end("connection_lost")
		case st == StatusActive && ph == PhaseThinking && time.Since(last) > orphan:
			go c.hangupWith(context.Background(), "Claude ist gerade nicht mehr erreichbar. Ich lege jetzt auf.", "orphaned")
			return
		}
	}
}

func (c *Call) endedTurn() Turn {
	r := c.EndReason()
	if r == "user_hung_up" {
		return Turn{Status: TurnUserHungUp, EndReason: r}
	}
	return Turn{Status: TurnCallEnded, EndReason: r}
}

func (c *Call) addTranscript(role, text string, interrupted bool) {
	text = strings.TrimSpace(text)
	if text == "" {
		return
	}
	line := store.TranscriptLine{Role: role, Text: text, Interrupted: interrupted, CreatedAt: time.Now().UTC()}
	if c.cfg.StoreTranscripts {
		if l, err := c.m.st.AddTranscript(context.Background(), c.ID, role, text, interrupted); err == nil {
			line = *l
		}
	}
	c.m.bus.Publish("transcript", map[string]any{"call_id": c.ID, "line": line})
	if med := c.currentMedia(); med != nil {
		med.sendJSON(map[string]any{"t": "transcript", "role": role, "text": text, "final": true, "interrupted": interrupted})
	}
}

// drainUtterances returns everything the user said that nobody has consumed yet.
func (c *Call) drainUtterances() []string {
	var out []string
	for {
		select {
		case u := <-c.utter:
			out = append(out, u.text)
		default:
			return out
		}
	}
}

// SpeakAndListen speaks text, then waits for the user's next utterance.
func (c *Call) SpeakAndListen(ctx context.Context, text string) (Turn, error) {
	c.op.Lock()
	defer c.op.Unlock()
	if c.Status() != StatusActive {
		if c.Status() == StatusEnded {
			return c.endedTurn(), nil
		}
		return Turn{Status: TurnCallEnded, EndReason: "not_answered"}, nil
	}
	c.touch()

	// The user talked while Claude was thinking: don't talk over them.
	if pending := c.drainUtterances(); len(pending) > 0 || c.userBusy() {
		said := strings.Join(pending, " ")
		if c.userBusy() {
			more, t, err := c.listen(ctx)
			if err != nil || t != nil {
				if t != nil {
					t.UserSaid = strings.TrimSpace(said + " " + t.UserSaid)
					if t.Status == TurnOK {
						t.Status = TurnUserSpokeFirst
					}
					return *t, err
				}
				return Turn{}, err
			}
			said = strings.TrimSpace(said + " " + more)
		}
		c.setPhase(PhaseThinking)
		return Turn{Status: TurnUserSpokeFirst, UserSaid: said, Spoken: false}, nil
	}

	interrupted, heard, err := c.speak(ctx, text)
	if err != nil {
		c.setPhase(PhaseThinking)
		return Turn{}, err
	}
	if c.Status() == StatusEnded {
		return c.endedTurn(), nil
	}
	said, t, err := c.listen(ctx)
	if err != nil {
		return Turn{}, err
	}
	if t != nil {
		t.Spoken = true
		t.Interrupted = interrupted
		if interrupted {
			t.HeardUntil = heard
		}
		return *t, nil
	}
	turn := Turn{Status: TurnOK, UserSaid: said, Spoken: true, Interrupted: interrupted}
	if interrupted {
		turn.HeardUntil = heard
	}
	return turn, nil
}

// Speak speaks text without listening afterwards.
func (c *Call) Speak(ctx context.Context, text string) error {
	c.op.Lock()
	defer c.op.Unlock()
	if c.Status() != StatusActive {
		return nil
	}
	_, _, err := c.speak(ctx, text)
	c.setPhase(PhaseThinking)
	return err
}

// Hangup optionally says goodbye, then ends the call.
func (c *Call) Hangup(ctx context.Context, closing string) {
	c.hangupWith(ctx, closing, "assistant_hung_up")
}

func (c *Call) hangupWith(ctx context.Context, closing, reason string) {
	c.op.Lock()
	defer c.op.Unlock()
	if c.Status() == StatusActive && strings.TrimSpace(closing) != "" {
		c.speak(ctx, closing)
	}
	c.end(reason)
}

func (c *Call) touch() {
	c.mu.Lock()
	c.lastActivity = time.Now()
	c.mu.Unlock()
}

func (c *Call) userBusy() bool {
	med := c.currentMedia()
	return med != nil && med.userBusy()
}

// waitMedia waits (bounded) for an audio connection.
func (c *Call) waitMedia(ctx context.Context, d time.Duration) *Media {
	deadline := time.NewTimer(d)
	defer deadline.Stop()
	for {
		if med := c.currentMedia(); med != nil {
			return med
		}
		select {
		case <-c.mediaUp:
		case <-deadline.C:
			return nil
		case <-c.ended:
			return nil
		case <-ctx.Done():
			return nil
		}
	}
}

// speak synthesizes sentence by sentence (next sentence is rendered while the current one plays).
// It returns whether the user barged in and roughly what they heard.
func (c *Call) speak(ctx context.Context, text string) (interrupted bool, heard string, err error) {
	clean := speech.CleanForSpeech(text)
	sentences := speech.SplitSentences(clean)
	if len(sentences) == 0 {
		return false, "", nil
	}
	med := c.waitMedia(ctx, 15*time.Second)
	if med == nil {
		if c.Status() == StatusEnded {
			return false, "", nil
		}
		return false, "", context.DeadlineExceeded
	}
	c.setPhase(PhaseSpeaking)

	playCtx, cancel := context.WithCancel(ctx)
	defer cancel()
	c.mu.Lock()
	c.stopPlayback = cancel
	c.mu.Unlock()
	defer func() {
		c.mu.Lock()
		c.stopPlayback = nil
		c.mu.Unlock()
	}()

	type rendered struct {
		pcm []float32
		err error
	}
	outRate := med.outRate()
	queue := make(chan rendered, 1)
	go func() {
		defer close(queue)
		for _, s := range sentences {
			if playCtx.Err() != nil {
				return
			}
			t0 := time.Now()
			pcm, rate, err := c.m.voice.Synthesize(playCtx, s)
			if err == nil {
				pcm = audio.Resample(pcm, rate, outRate)
				c.m.log.Debug("tts", "ms", time.Since(t0).Milliseconds(), "chars", len(s))
			}
			select {
			case queue <- rendered{pcm, err}:
			case <-playCtx.Done():
				return
			}
		}
	}()

	med.sendJSON(map[string]any{"t": "utt_start", "text": clean})
	var heardParts []string
	for i := 0; i < len(sentences); i++ {
		r, ok := <-queue
		if !ok {
			break
		}
		if r.err != nil {
			err = r.err
			break
		}
		played, total := med.play(playCtx, r.pcm)
		if playCtx.Err() != nil {
			interrupted = c.Status() == StatusActive && ctx.Err() == nil
			if played > 300 {
				heardParts = append(heardParts, partialSentence(sentences[i], played, total))
			}
			break
		}
		heardParts = append(heardParts, sentences[i])
	}
	med.sendJSON(map[string]any{"t": "utt_end"})
	heard = strings.Join(heardParts, " ")
	if interrupted {
		med.sendJSON(map[string]any{"t": "stop_playback"})
		c.addTranscript("assistant", heard+" …", true)
	} else {
		c.addTranscript("assistant", clean, false)
	}
	med.requestVADReset(!c.cfg.BargeIn)
	return interrupted, heard, err
}

// partialSentence guesses the words heard after playedMs of totalMs.
func partialSentence(s string, playedMs, totalMs int) string {
	words := strings.Fields(s)
	if totalMs <= 0 || len(words) == 0 {
		return ""
	}
	n := len(words) * playedMs / totalMs
	if n > len(words) {
		n = len(words)
	}
	return strings.Join(words[:n], " ")
}

// listen waits for the next complete utterance. It returns (text, nil, nil) on success,
// or a terminal Turn (silence / hung up) as second value. Consecutive segments separated by
// short pauses are joined: we return once the user has been quiet (VAD idle, no STT pending)
// for a moment.
func (c *Call) listen(ctx context.Context) (string, *Turn, error) {
	c.setPhase(PhaseListening)
	timeout := time.Duration(c.cfg.ListenTimeoutSec) * time.Second
	deadline := time.Now().Add(timeout)
	tick := time.NewTicker(50 * time.Millisecond)
	defer tick.Stop()
	const settle = 200 * time.Millisecond
	var parts []string
	var quietSince time.Time
	for {
		select {
		case u := <-c.utter:
			parts = append(parts, u.text)
			quietSince = time.Time{}
		case <-tick.C:
		case <-c.ended:
			t := c.endedTurn()
			t.UserSaid = strings.Join(parts, " ")
			return "", &t, nil
		case <-ctx.Done():
			c.setPhase(PhaseThinking)
			return "", nil, ctx.Err()
		}
		busy := c.userBusy()
		if busy {
			quietSince = time.Time{}
			// Someone is talking: don't time out in the middle of a sentence.
			if time.Until(deadline) < 10*time.Second {
				deadline = time.Now().Add(10 * time.Second)
			}
			continue
		}
		if len(parts) > 0 {
			if quietSince.IsZero() {
				quietSince = time.Now()
			}
			if time.Since(quietSince) >= settle {
				c.setPhase(PhaseThinking)
				return strings.Join(parts, " "), nil, nil
			}
			continue
		}
		if time.Now().After(deadline) {
			c.setPhase(PhaseThinking)
			return "", &Turn{Status: TurnSilence}, nil
		}
	}
}

// deliver is called by the media STT worker with a finished utterance.
func (c *Call) deliver(text string) {
	c.addTranscript("user", text, false)
	select {
	case c.utter <- utterance{text: text, at: time.Now()}:
	default:
		c.m.log.Warn("utterance queue full, dropping", "call", c.ID)
	}
}

// onSpeechStart is called by media when the VAD detects the user starting to speak.
func (c *Call) onSpeechStart() {
	c.mu.Lock()
	ph, stop := c.phase, c.stopPlayback
	c.mu.Unlock()
	c.m.bus.Publish("user_speaking", map[string]any{"call_id": c.ID})
	if ph == PhaseSpeaking && c.cfg.BargeIn && stop != nil {
		stop()
	}
}
