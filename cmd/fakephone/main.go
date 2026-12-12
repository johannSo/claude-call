// Command fakephone simulates the Claude Call Android app for testing without a phone:
// it pairs, receives encrypted UnifiedPush messages, answers calls and speaks a script.
//
//	fakephone -server http://localhost:8080 -code <pairing code> -models ./data/models \
//	  -say "Ja, mach das." -say "Nein, danke. Tschüss."
package main

import (
	"context"
	"encoding/json"
	"flag"
	"fmt"
	"os"
	"os/signal"
	"path/filepath"
	"strings"

	"github.com/johannSo/claude-call/internal/fakephone"
	"github.com/johannSo/claude-call/internal/speech"
)

type lines []string

func (l *lines) String() string     { return strings.Join(*l, " | ") }
func (l *lines) Set(v string) error { *l = append(*l, v); return nil }

type state struct {
	Server, DeviceID, Token string
}

func main() {
	server := flag.String("server", "http://localhost:8080", "Claude Call server URL")
	code := flag.String("code", "", "pairing code (only needed the first time)")
	modelsDir := flag.String("models", "./data/models", "models dir (for the user's voice)")
	voice := flag.String("voice", "vits-piper-de_DE-thorsten-medium", "Piper voice dir used to speak the script")
	stateFile := flag.String("state", "fakephone.json", "where to store the device token")
	pushAddr := flag.String("push-addr", "127.0.0.1:0", "listen address of the fake UnifiedPush endpoint")
	decline := flag.Bool("decline", false, "decline incoming calls")
	var script lines
	flag.Var(&script, "say", "a sentence the user says (repeatable, one per turn)")
	flag.Parse()

	ctx, stop := signal.NotifyContext(context.Background(), os.Interrupt)
	defer stop()

	var p *fakephone.Phone
	var st state
	if b, err := os.ReadFile(*stateFile); err == nil && *code == "" {
		json.Unmarshal(b, &st)
		p = &fakephone.Phone{Server: st.Server, DeviceID: st.DeviceID, Token: st.Token}
	} else {
		if *code == "" {
			fail("no saved pairing; pass -code from the Handys page")
		}
		var err error
		p, err = fakephone.Pair(ctx, strings.TrimRight(*server, "/"), *code, "Fakephone")
		if err != nil {
			fail("pairing: %v", err)
		}
		b, _ := json.MarshalIndent(state{p.Server, p.DeviceID, p.Token}, "", "  ")
		os.WriteFile(*stateFile, b, 0o600)
		fmt.Println("paired as", p.DeviceID)
	}
	tts, err := speech.NewSherpaPiperTTS(filepath.Join(*modelsDir, *voice), "user", 0)
	if err != nil {
		fail("voice: %v", err)
	}
	p.Voice = tts
	p.Script = script
	p.Decline = *decline
	p.HangupWhenDone = false
	p.Logf = func(f string, a ...any) { fmt.Printf(f+"\n", a...) }
	if err := p.ListenPush(ctx, *pushAddr); err != nil {
		fail("push: %v", err)
	}
	defer p.Close()
	fmt.Println("waiting for calls … (Ctrl+C to quit)")
	for {
		r, err := p.WaitCallEnd(ctx)
		if err != nil {
			return
		}
		fmt.Println("call ended:", r)
	}
}

func fail(f string, a ...any) {
	fmt.Fprintf(os.Stderr, "fakephone: "+f+"\n", a...)
	os.Exit(1)
}
