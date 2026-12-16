package mcpserver

import (
	"testing"

	"github.com/johannSo/claude-call/internal/agent"
)

func TestCaller(t *testing.T) {
	codex, claude := agent.Agent{ID: "codex", Name: "Codex"}, agent.Agent{ID: "claude", Name: "Claude"}
	cases := []struct {
		registered, name, title string
		client                  string
		agent                   agent.Agent
	}{
		{"Claude Code (claude-call)", "claude-code", "Claude Code", "Claude Code (claude-call)", claude},
		{"CI-Runner", "codex-mcp-client", "Codex", "CI-Runner", codex},
		{"", "codex-mcp-client", "", "codex-mcp-client", codex},
		{"Codex", "mcp", "", "Codex", codex}, // handshake says nothing, the registration does
		{"CI-Runner", "my-sdk", "Werkbank", "CI-Runner", agent.Agent{ID: agent.Other, Name: "my-sdk"}},
		{"", "", "", "MCP", agent.Agent{ID: agent.Other, Name: "KI-Assistent"}},
	}
	for _, c := range cases {
		if client, a := caller(c.registered, c.name, c.title); client != c.client || a != c.agent {
			t.Errorf("caller(%q, %q, %q) = %q, %+v", c.registered, c.name, c.title, client, a)
		}
	}
}
