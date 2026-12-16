package agent

import (
	"strings"
	"testing"
)

func TestIdentifyKnownHarnesses(t *testing.T) {
	cases := map[string]string{
		"claude-code":                       "claude",
		"claude-ai":                         "claude",
		"ClaudeAI":                          "claude",
		"Anthropic/ClaudeAI":                "claude",
		"Claude Code (claude-call)":         "claude",
		"claude-ai (via mcp-remote 0.1.37)": "claude",
		"Claude Code for VS Code":           "claude",
		"codex-mcp-client":                  "codex",
		"Codex":                             "codex",
		"OpenAI Codex":                      "codex",
		"openai-mcp":                        "chatgpt",
		"ChatGPT":                           "chatgpt",
		"gemini-cli-mcp-client":             "gemini",
		"Gemini CLI (claude-call)":          "gemini",
		"antigravity-client":                "antigravity",
		"cursor-vscode":                     "cursor",
		"Visual Studio Code":                "copilot",
		"github-copilot-developer":          "copilot",
		"copilot-cli":                       "copilot",
		"windsurf-client":                   "windsurf",
		"Cline":                             "cline",
		"Roo Code":                          "roo",
		"roo-cline":                         "roo",
		"Kilo Code":                         "kilo",
		"opencode":                          "opencode",
		"goose":                             "goose",
		"Zed":                               "zed",
		"amp-mcp-client":                    "amp",
		"qwen-cli-mcp-client":               "qwen",
		"Kiro CLI":                          "kiro",
		"Q-DEV-CLI":                         "kiro",
		"JetBrains Junie":                   "junie",
		"Mistral Vibe":                      "mistral",
	}
	for name, want := range cases {
		if got := Identify(name); got.ID != want {
			t.Errorf("Identify(%q) = %+v, want %s", name, got, want)
		}
	}
}

func TestIdentifyUnknown(t *testing.T) {
	cases := map[string]string{
		"Example Client":              "Example Client", // contains "amp", but not as a word
		"My Bot (claude-call)":        "My Bot",
		"claude-call":                 "KI-Assistent",
		"MCP":                         "KI-Assistent",
		"mcp-client":                  "KI-Assistent",
		"":                            "KI-Assistent",
		"  zwei   Wörter\n":           "zwei Wörter",
		"…":                           "KI-Assistent",
		strings.Repeat("langname", 9): strings.Repeat("langname", 4) + "langnam…",
	}
	for name, want := range cases {
		if got := Identify(name); got.ID != Other || got.Name != want {
			t.Errorf("Identify(%q) = %+v, want other/%q", name, got, want)
		}
	}
}

// What the client says about itself counts first, but a name that says nothing must not hide one
// further back that does.
func TestIdentifyOrder(t *testing.T) {
	if got := Identify("codex-mcp-client", "Claude Code"); got.ID != "codex" {
		t.Errorf("handshake must win: %+v", got)
	}
	if got := Identify("mcp", "Claude Code (claude-call)"); got.ID != "claude" {
		t.Errorf("fallback to the registered name: %+v", got)
	}
	if got := Identify("python-sdk", "CI-Runner"); got != (Agent{Other, "python-sdk"}) {
		t.Errorf("first usable name: %+v", got)
	}
	if got := Identify("mcp", "CI-Runner"); got != (Agent{Other, "CI-Runner"}) {
		t.Errorf("generic names are skipped: %+v", got)
	}
}

func TestForCall(t *testing.T) {
	cases := []struct {
		id, source, client string
		want               Agent
	}{
		{"codex", "mcp", "CI-Runner", Agent{"codex", "Codex"}},
		{"other", "mcp", "Werkbank", Agent{Other, "Werkbank"}},
		{"other", "mcp", "MCP", Agent{Other, "KI-Assistent"}},
		{"", "mcp", "Claude Code (claude-call)", Agent{"claude", "Claude"}}, // stored before the column existed
		{"", "test", "Echo-Bot", Agent{Test, "Echo-Bot"}},
		{"test", "test", "Echo-Bot", Agent{Test, "Echo-Bot"}},
	}
	for _, c := range cases {
		if got := ForCall(c.id, c.source, c.client); got != c.want {
			t.Errorf("ForCall(%q, %q, %q) = %+v, want %+v", c.id, c.source, c.client, got, c.want)
		}
	}
}

func TestKnownIsConsistent(t *testing.T) {
	seen := map[string]bool{Other: true, Test: true}
	for _, a := range Known() {
		if seen[a.ID] {
			t.Errorf("duplicate id %q", a.ID)
		}
		seen[a.ID] = true
		if got := Identify(a.Name); got != a {
			t.Errorf("Identify(%q) = %+v, want %+v", a.Name, got, a)
		}
	}
}
