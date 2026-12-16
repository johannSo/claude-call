package main

import (
	"bytes"
	"os"
	"path/filepath"
	"testing"
)

// Every known harness has a logo on all platforms, and the generated files match the SVGs.
func TestGeneratedFilesAreCurrent(t *testing.T) {
	root := filepath.Join("..", "..")
	files, err := generate(root)
	if err != nil {
		t.Fatal(err)
	}
	for name, want := range files {
		if got, err := os.ReadFile(filepath.Join(root, name)); err != nil || !bytes.Equal(got, want) {
			t.Errorf("%s is out of date (%v): run `go run ./cmd/agentlogos`", name, err)
		}
	}
}

func TestSpellOut(t *testing.T) {
	cases := map[string]string{
		"M1 2a1.5 1.5 0 011.2.4z":        "M 1 2 a 1.5 1.5 0 0 1 1.2 .4 z",
		"M.5-.5l1e-3-2H4":                "M .5 -.5 l 1e-3 -2 H 4",
		"m0 0a1 1 0 10-2-3 1 1 0 00.5.5": "m 0 0 a 1 1 0 1 0 -2 -3 1 1 0 0 0 .5 .5",
	}
	for in, want := range cases {
		if got, err := spellOut(in); err != nil || got != want {
			t.Errorf("spellOut(%q) = %q, %v, want %q", in, got, err, want)
		}
	}
	if _, err := spellOut("M1 2 3"); err == nil {
		// Only checked when the next command starts.
		if _, err := spellOut("M1 2 3z"); err == nil {
			t.Error("incomplete arguments accepted")
		}
	}
}
