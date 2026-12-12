// Package speech defines speech-to-text, text-to-speech and voice-activity
// interfaces plus their sherpa-onnx and OpenAI-compatible implementations.
package speech

import (
	"context"
	"strings"
	"unicode"
)

// STT turns a finished utterance into text.
type STT interface {
	Transcribe(ctx context.Context, samples []float32, sampleRate int) (string, error)
	Name() string
	Close()
}

// TTS turns one sentence (or short text) into mono PCM.
type TTS interface {
	Synthesize(ctx context.Context, text string, speed float32) (samples []float32, sampleRate int, err error)
	Name() string
	Close()
}

// VADEvent is emitted by a VAD while it is fed audio.
type VADEvent struct {
	Kind    VADEventKind
	Samples []float32 // only for SpeechEnd: the whole utterance at the VAD sample rate
}

type VADEventKind int

const (
	SpeechStart VADEventKind = iota + 1
	SpeechEnd
)

// VAD is a stateful, per-call voice activity detector. Not safe for concurrent use.
type VAD interface {
	// Feed accepts 16 kHz mono samples and returns events in order.
	Feed(samples []float32) []VADEvent
	// Reset drops any partial speech.
	Reset()
	Close()
}

// VADFactory creates a fresh VAD per call.
type VADFactory interface {
	NewVAD(minSilenceMs int) (VAD, error)
}

// SplitSentences splits text at sentence boundaries so TTS can start early.
// Very short fragments are merged into the following sentence.
func SplitSentences(text string) []string {
	text = strings.TrimSpace(text)
	if text == "" {
		return nil
	}
	var out []string
	var cur strings.Builder
	runes := []rune(text)
	for i, r := range runes {
		cur.WriteRune(r)
		if r == '.' || r == '!' || r == '?' || r == ';' || r == ':' || r == '\n' {
			next := rune(0)
			if i+1 < len(runes) {
				next = runes[i+1]
			}
			// "z.B." / "3.5" / "..." are not boundaries.
			if next != 0 && !unicode.IsSpace(next) {
				continue
			}
			if r == '.' && isAbbreviation(cur.String()) {
				continue
			}
			s := strings.TrimSpace(cur.String())
			if len([]rune(s)) >= 12 || next == 0 {
				if s != "" {
					out = append(out, s)
				}
				cur.Reset()
			}
		}
	}
	if s := strings.TrimSpace(cur.String()); s != "" {
		out = append(out, s)
	}
	return out
}

var abbreviations = map[string]bool{
	"z.b.": true, "d.h.": true, "u.a.": true, "bzw.": true, "ca.": true, "usw.": true, "etc.": true,
	"dr.": true, "nr.": true, "vgl.": true, "inkl.": true, "evtl.": true, "ggf.": true, "z.t.": true,
	"e.g.": true, "i.e.": true, "vs.": true, "mr.": true, "mrs.": true, "st.": true, "s.": true,
}

func isAbbreviation(s string) bool {
	f := strings.Fields(s)
	if len(f) == 0 {
		return false
	}
	return abbreviations[strings.ToLower(f[len(f)-1])]
}

// CleanForSpeech strips markdown and symbols that TTS would read out literally.
func CleanForSpeech(text string) string {
	repl := strings.NewReplacer(
		"**", "", "__", "", "`", "", "#", "", "*", "", "_", " ", "~", "",
		"->", " ", "=>", " ", "|", " ", "[", "", "]", "",
	)
	text = repl.Replace(text)
	lines := strings.Split(text, "\n")
	for i, l := range lines {
		l = strings.TrimSpace(l)
		l = strings.TrimLeft(l, "-•>")
		lines[i] = strings.TrimSpace(l)
	}
	return strings.Join(strings.Fields(strings.Join(lines, "\n")), " ")
}
