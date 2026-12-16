// Package mcpserver exposes the call tools over MCP (Streamable HTTP).
package mcpserver

import (
	"cmp"
	"context"
	"errors"
	"fmt"
	"log/slog"
	"time"

	"github.com/modelcontextprotocol/go-sdk/auth"
	"github.com/modelcontextprotocol/go-sdk/mcp"

	"github.com/johannSo/claude-call/internal/agent"
	"github.com/johannSo/claude-call/internal/call"
)

const instructions = `Claude Call lets you phone the user. Their phone rings like a normal call; when they answer, ` +
	`everything you pass as text is spoken aloud (TTS) and everything they say comes back to you as text (STT).

How to use it:
- call_user starts the call and speaks your opening line. Use it when you need a decision, are blocked, ` +
	`or have something the user explicitly wanted to hear about by phone.
- Then alternate: read user_said, answer with say (which speaks and then waits for the reply).
- End with hang_up (optionally with a short goodbye). Always hang up when the conversation is done.

Speaking style: short, natural spoken sentences in the user's language (default German). ` +
	`No markdown, no lists, no code, no URLs, no file paths read out character by character. ` +
	`Summarize instead of reading details. One question at a time.

Statuses: "declined"/"no_answer"/"busy" → the user can't talk now; continue your work or wait. ` +
	`"silence" → ask once if they are still there, otherwise hang up. "user_spoke_first" → the user talked ` +
	`before you did; your text was NOT spoken, respond to what they said. "interrupted": true → they cut ` +
	`you off; heard_until shows roughly what they heard. "user_hung_up"/"call_ended" → the call is over.`

type Server struct {
	calls *call.Manager
	log   *slog.Logger
	mcp   *mcp.Server
}

type CallUserIn struct {
	Reason  string `json:"reason" jsonschema:"Short reason shown on the incoming call screen, e.g. 'Frage zum Deployment'"`
	Opening string `json:"opening" jsonschema:"First sentence(s) you say when the user answers. Spoken text, no markdown."`
	Device  string `json:"device,omitempty" jsonschema:"Optional device name or id. Default: all phones and active desktops ring."`
}

type CallUserOut struct {
	CallID      string `json:"call_id,omitempty"`
	Status      string `json:"status" jsonschema:"answered | declined | no_answer | busy | unavailable | user_hung_up | call_ended | silence | user_spoke_first"`
	UserSaid    string `json:"user_said,omitempty"`
	Interrupted bool   `json:"interrupted,omitempty"`
	HeardUntil  string `json:"heard_until,omitempty"`
	Message     string `json:"message,omitempty"`
}

type SayIn struct {
	CallID string `json:"call_id"`
	Text   string `json:"text" jsonschema:"What to say. Short spoken sentences, no markdown."`
}

type SayOut struct {
	Status      string `json:"status" jsonschema:"ok | silence | user_spoke_first | user_hung_up | call_ended"`
	UserSaid    string `json:"user_said,omitempty"`
	Spoken      bool   `json:"spoken"`
	Interrupted bool   `json:"interrupted,omitempty"`
	HeardUntil  string `json:"heard_until,omitempty"`
	EndReason   string `json:"end_reason,omitempty"`
}

type HangUpIn struct {
	CallID  string `json:"call_id"`
	Closing string `json:"closing,omitempty" jsonschema:"Optional goodbye sentence spoken before hanging up."`
}

type HangUpOut struct {
	Status string `json:"status"`
}

func New(calls *call.Manager, version string, log *slog.Logger) *Server {
	s := &Server{calls: calls, log: log}
	srv := mcp.NewServer(&mcp.Implementation{Name: "claude-call", Title: "Claude Call", Version: version},
		&mcp.ServerOptions{Instructions: instructions})
	mcp.AddTool(srv, &mcp.Tool{
		Name:        "call_user",
		Title:       "Call the user's phone",
		Description: "Rings the user's phone. When they answer, speaks `opening` and waits for their reply, which is returned as user_said. Blocks while ringing (up to ~45 s) and while listening.",
	}, s.callUser)
	mcp.AddTool(srv, &mcp.Tool{
		Name:        "say",
		Title:       "Say something and listen",
		Description: "Speaks `text` in the active call, then waits for and returns the user's reply (user_said).",
	}, s.say)
	mcp.AddTool(srv, &mcp.Tool{
		Name:        "hang_up",
		Title:       "Hang up",
		Description: "Optionally speaks `closing`, then ends the call.",
	}, s.hangUp)
	s.mcp = srv
	return s
}

func (s *Server) MCP() *mcp.Server { return s.mcp }

// clientNames returns the name the client is registered under (OAuth client or access token) and
// what it calls itself in the MCP handshake.
func clientNames(ctx context.Context, req *mcp.CallToolRequest) (registered, name, title string) {
	if ti := auth.TokenInfoFromContext(ctx); ti != nil {
		registered, _ = ti.Extra["client_name"].(string)
	}
	if req != nil && req.Session != nil {
		if p := req.Session.InitializeParams(); p != nil && p.ClientInfo != nil {
			name, title = p.ClientInfo.Name, p.ClientInfo.Title
		}
	}
	return registered, name, title
}

// caller returns the client name for the call log and the harness the apps show. The handshake
// decides about the harness: an access token named "CI-Runner" says nothing about who uses it.
func caller(registered, name, title string) (string, agent.Agent) {
	return cmp.Or(registered, name, "MCP"), agent.Identify(name, title, registered)
}

// keepAlive sends progress notifications every 5 s while fn runs, if the client asked for progress.
func keepAlive(ctx context.Context, req *mcp.CallToolRequest, what string) func() {
	tok := req.Params.GetProgressToken()
	if tok == nil || req.Session == nil {
		return func() {}
	}
	ctx, cancel := context.WithCancel(ctx)
	go func() {
		t := time.NewTicker(5 * time.Second)
		defer t.Stop()
		n := 0.0
		for {
			select {
			case <-ctx.Done():
				return
			case <-t.C:
				n++
				req.Session.NotifyProgress(ctx, &mcp.ProgressNotificationParams{ProgressToken: tok, Progress: n, Message: what})
			}
		}
	}()
	return cancel
}

func (s *Server) callUser(ctx context.Context, req *mcp.CallToolRequest, in CallUserIn) (*mcp.CallToolResult, CallUserOut, error) {
	if in.Opening == "" {
		return nil, CallUserOut{}, errors.New("opening is required")
	}
	client, who := caller(clientNames(ctx, req))
	c, err := s.calls.Start(ctx, call.StartOptions{Device: in.Device, Reason: in.Reason, Source: "mcp", ClientName: client, Agent: who})
	switch {
	case errors.Is(err, call.ErrBusy):
		return nil, CallUserOut{Status: "busy", Message: "The user is already in a call."}, nil
	case err != nil:
		return nil, CallUserOut{Status: "unavailable", Message: err.Error()}, nil
	}
	stop := keepAlive(ctx, req, "ringing")
	res := c.WaitAnswered(ctx)
	stop()
	if res != "answered" {
		if res == "cancelled" {
			c.AdminHangup()
			return nil, CallUserOut{}, ctx.Err()
		}
		status := res
		if status != "declined" && status != "no_answer" {
			status = "call_ended"
		}
		return nil, CallUserOut{CallID: c.ID, Status: status}, nil
	}
	stop = keepAlive(ctx, req, "in call")
	t, err := c.SpeakAndListen(ctx, in.Opening)
	stop()
	if err != nil {
		return nil, CallUserOut{}, fmt.Errorf("call %s: %w", c.ID, err)
	}
	st := t.Status
	if st == call.TurnOK {
		st = "answered"
	}
	return nil, CallUserOut{CallID: c.ID, Status: st, UserSaid: t.UserSaid, Interrupted: t.Interrupted, HeardUntil: t.HeardUntil}, nil
}

func (s *Server) say(ctx context.Context, req *mcp.CallToolRequest, in SayIn) (*mcp.CallToolResult, SayOut, error) {
	c, ok := s.calls.Get(in.CallID)
	if !ok {
		return nil, SayOut{Status: call.TurnCallEnded, EndReason: "unknown_or_ended_call"}, nil
	}
	stop := keepAlive(ctx, req, "in call")
	t, err := c.SpeakAndListen(ctx, in.Text)
	stop()
	if err != nil {
		return nil, SayOut{}, err
	}
	return nil, SayOut(t), nil
}

func (s *Server) hangUp(ctx context.Context, req *mcp.CallToolRequest, in HangUpIn) (*mcp.CallToolResult, HangUpOut, error) {
	c, ok := s.calls.Get(in.CallID)
	if !ok {
		return nil, HangUpOut{Status: "already_ended"}, nil
	}
	c.Hangup(ctx, in.Closing)
	return nil, HangUpOut{Status: "ended"}, nil
}
