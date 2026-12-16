// Package push sends UnifiedPush messages as encrypted Web Push (RFC 8291, VAPID).
package push

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"io"
	"log/slog"
	"net/http"
	"strings"
	"time"

	webpush "github.com/SherClockHolmes/webpush-go"

	"github.com/johannSo/claude-call/internal/store"
)

// Message is the JSON payload the app receives (after decryption).
type Message struct {
	Type      string    `json:"type"` // incoming_call | cancel_call | test
	CallID    string    `json:"call_id,omitempty"`
	Reason    string    `json:"reason,omitempty"`
	Agent     string    `json:"agent,omitempty"`      // who calls (incoming_call), see package agent
	AgentName string    `json:"agent_name,omitempty"` // its name as shown to the user
	ExpiresAt time.Time `json:"expires_at,omitempty"`
	ServerURL string    `json:"server_url"`
}

var ErrNoEndpoint = errors.New("Gerät hat keinen UnifiedPush-Endpunkt registriert")
var ErrGone = errors.New("UnifiedPush-Endpunkt existiert nicht mehr")

type Sender struct {
	st         *store.Store
	log        *slog.Logger
	publicURL  string
	vapidPub   string
	vapidPriv  string
	httpClient *http.Client
}

const vapidKey = "vapid"

type vapidKeys struct {
	Public  string `json:"public"`
	Private string `json:"private"`
}

// NewSender loads or creates the server's VAPID key pair.
func NewSender(ctx context.Context, st *store.Store, publicURL string, log *slog.Logger) (*Sender, error) {
	var k vapidKeys
	raw, err := st.GetSetting(ctx, vapidKey)
	if errors.Is(err, store.ErrNotFound) {
		priv, pub, err := webpush.GenerateVAPIDKeys()
		if err != nil {
			return nil, err
		}
		k = vapidKeys{Public: pub, Private: priv}
		b, _ := json.Marshal(k)
		if err := st.PutSetting(ctx, vapidKey, string(b)); err != nil {
			return nil, err
		}
	} else if err != nil {
		return nil, err
	} else if err := json.Unmarshal([]byte(raw), &k); err != nil {
		return nil, err
	}
	return &Sender{st: st, log: log, publicURL: publicURL, vapidPub: k.Public, vapidPriv: k.Private,
		httpClient: &http.Client{Timeout: 15 * time.Second}}, nil
}

// VAPIDPublicKey is handed to the app so its distributor can verify our pushes.
func (s *Sender) VAPIDPublicKey() string { return s.vapidPub }

// Send delivers msg to the device. urgent=true sets Urgency: high (needed to wake a dozing phone).
func (s *Sender) Send(ctx context.Context, d *store.Device, msg Message, ttl time.Duration, urgent bool) error {
	if d.PushEndpoint == "" || d.PushP256dh == "" || d.PushAuth == "" {
		return ErrNoEndpoint
	}
	msg.ServerURL = s.publicURL
	payload, _ := json.Marshal(msg)
	urgency := webpush.UrgencyNormal
	if urgent {
		urgency = webpush.UrgencyHigh
	}
	subscriber := s.publicURL
	if !strings.HasPrefix(subscriber, "https://") {
		subscriber = "mailto:claude-call@localhost"
	}
	resp, err := webpush.SendNotificationWithContext(ctx, payload, &webpush.Subscription{
		Endpoint: d.PushEndpoint,
		Keys:     webpush.Keys{P256dh: d.PushP256dh, Auth: d.PushAuth},
	}, &webpush.Options{
		HTTPClient:      s.httpClient,
		Subscriber:      subscriber,
		TTL:             max(1, int(ttl.Seconds())),
		Urgency:         urgency,
		VAPIDPublicKey:  s.vapidPub,
		VAPIDPrivateKey: s.vapidPriv,
		Topic:           msg.CallID,
	})
	if err != nil {
		s.st.SetPushResult(ctx, d.ID, "error", err.Error())
		return fmt.Errorf("push: %w", err)
	}
	defer resp.Body.Close()
	switch {
	case resp.StatusCode == http.StatusNotFound || resp.StatusCode == http.StatusGone:
		s.st.SetPushResult(ctx, d.ID, "gone", resp.Status)
		return ErrGone
	case resp.StatusCode/100 != 2:
		b, _ := io.ReadAll(io.LimitReader(resp.Body, 512))
		e := fmt.Sprintf("%s: %s", resp.Status, strings.TrimSpace(string(b)))
		s.st.SetPushResult(ctx, d.ID, "error", e)
		return fmt.Errorf("push: %s", e)
	}
	s.st.SetPushResult(ctx, d.ID, "ok", "")
	s.log.Debug("push sent", "device", d.ID, "type", msg.Type, "status", resp.StatusCode)
	return nil
}
