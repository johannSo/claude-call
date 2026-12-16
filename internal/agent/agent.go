// Package agent works out which AI harness (Claude, Codex, Gemini CLI, …) is behind an MCP client,
// so the apps can show its name and logo when it calls.
package agent

import (
	"strings"
	"unicode"
)

// IDs with a meaning of their own. All other IDs name a known harness; the apps have a logo for each.
const (
	Other = "other" // unknown harness: the apps show the first letter of the name
	Test  = "test"  // test call from the echo bot
)

// Agent is the harness behind a call. ID is stable and part of the API, Name is shown to the user.
type Agent struct {
	ID   string
	Name string
}

// fallbackName is shown when the client has no usable name.
const fallbackName = "KI-Assistent"

var echoBot = Agent{ID: Test, Name: "Echo-Bot"}

// known lists the harnesses with the names they report in the MCP handshake (clientInfo), register
// with over OAuth, or are called by people. Names are compared word by word: "amp-mcp-client"
// matches "amp", "Example" does not.
var known = []struct {
	Agent
	names []string
}{
	{Agent{"claude", "Claude"}, []string{"claude", "claudeai", "claudecode", "anthropic"}},
	{Agent{"codex", "Codex"}, []string{"codex", "openai codex", "chatgpt codex"}},
	{Agent{"chatgpt", "ChatGPT"}, []string{"chatgpt", "openai"}},
	{Agent{"gemini", "Gemini"}, []string{"gemini", "google gemini"}},
	{Agent{"antigravity", "Antigravity"}, []string{"antigravity", "google antigravity"}},
	{Agent{"cursor", "Cursor"}, []string{"cursor"}},
	// VS Code is the MCP client of Copilot's agent mode.
	{Agent{"copilot", "Copilot"}, []string{"copilot", "github copilot", "visual studio code", "vscode", "vs code"}},
	{Agent{"windsurf", "Windsurf"}, []string{"windsurf", "codeium"}},
	{Agent{"cline", "Cline"}, []string{"cline"}},
	{Agent{"roo", "Roo Code"}, []string{"roo", "roocode"}},
	{Agent{"kilo", "Kilo Code"}, []string{"kilo", "kilocode"}},
	{Agent{"opencode", "OpenCode"}, []string{"opencode"}},
	{Agent{"goose", "Goose"}, []string{"goose"}},
	{Agent{"zed", "Zed"}, []string{"zed"}},
	{Agent{"amp", "Amp"}, []string{"amp", "ampcode", "sourcegraph amp"}},
	{Agent{"qwen", "Qwen Code"}, []string{"qwen"}},
	{Agent{"kiro", "Kiro"}, []string{"kiro", "q dev cli", "amazon q"}},
	{Agent{"warp", "Warp"}, []string{"warp"}},
	{Agent{"junie", "Junie"}, []string{"junie", "jetbrains"}},
	{Agent{"trae", "Trae"}, []string{"trae"}},
	{Agent{"openhands", "OpenHands"}, []string{"openhands"}},
	{Agent{"hermes", "Hermes"}, []string{"hermes", "nous hermes"}},
	{Agent{"openclaw", "OpenClaw"}, []string{"openclaw"}},
	{Agent{"mistral", "Mistral Vibe"}, []string{"mistral"}},
	{Agent{"kimi", "Kimi"}, []string{"kimi"}},
	{Agent{"grok", "Grok"}, []string{"grok"}},
	{Agent{"devin", "Devin"}, []string{"devin"}},
	{Agent{"qoder", "Qoder"}, []string{"qoder"}},
	{Agent{"codebuddy", "CodeBuddy"}, []string{"codebuddy"}},
}

// Known returns every harness the apps have a logo for.
func Known() []Agent {
	out := make([]Agent, len(known))
	for i, k := range known {
		out[i] = k.Agent
	}
	return out
}

// Identify returns the harness for the names a client goes by, most trustworthy first. The first
// name that belongs to a known harness decides; otherwise the result is Other with the first
// usable name.
func Identify(names ...string) Agent {
	for _, n := range names {
		if a, ok := match(n); ok {
			return a
		}
	}
	for _, n := range names {
		if n = displayName(n); n != "" {
			return Agent{ID: Other, Name: n}
		}
	}
	return Agent{ID: Other, Name: fallbackName}
}

// ForCall returns the harness of a stored call. id is what Identify returned when the call was
// made, or "" for calls from before it was stored.
func ForCall(id, source, clientName string) Agent {
	if id == Test || source == "test" {
		return echoBot
	}
	for _, k := range known {
		if k.ID == id {
			return k.Agent
		}
	}
	if id == Other {
		if n := displayName(clientName); n != "" {
			return Agent{ID: Other, Name: n}
		}
		return Agent{ID: Other, Name: fallbackName}
	}
	return Identify(clientName)
}

// match finds the known harness whose name comes first in s: "Claude Code for VS Code" is Claude.
// Of two names at the same place the longer one wins: "OpenAI Codex" is Codex.
func match(s string) (Agent, bool) {
	ws := words(s)
	for i := range ws {
		var best Agent
		bestLen := 0
		for _, k := range known {
			for _, n := range k.names {
				if nw := strings.Fields(n); len(nw) > bestLen && hasPrefix(ws[i:], nw) {
					best, bestLen = k.Agent, len(nw)
				}
			}
		}
		if bestLen > 0 {
			return best, true
		}
	}
	return Agent{}, false
}

// words splits s into lower-case words and drops the name of this server: some clients register as
// "Gemini CLI (claude-call)", which does not make them Claude.
func words(s string) []string {
	ws := strings.FieldsFunc(strings.ToLower(s), func(r rune) bool { return !unicode.IsLetter(r) && !unicode.IsDigit(r) })
	out := ws[:0]
	for i := 0; i < len(ws); i++ {
		if ws[i] == "claude" && i+1 < len(ws) && ws[i+1] == "call" {
			i++
			continue
		}
		out = append(out, ws[i])
	}
	return out
}

func hasPrefix(ws, prefix []string) bool {
	if len(ws) < len(prefix) {
		return false
	}
	for i, p := range prefix {
		if ws[i] != p {
			return false
		}
	}
	return true
}

// displayName tidies the name of an unknown client for the call screen; "" if it says nothing.
func displayName(s string) string {
	if i := strings.Index(strings.ToLower(s), "(claude-call)"); i >= 0 {
		s = s[:i]
	}
	s = strings.Join(strings.Fields(s), " ")
	useful := false
	for _, w := range words(s) {
		switch w {
		case "mcp", "client", "unknown":
		default:
			useful = true
		}
	}
	if !useful {
		return ""
	}
	if r := []rune(s); len(r) > 40 {
		s = strings.TrimSpace(string(r[:39])) + "…"
	}
	return s
}
