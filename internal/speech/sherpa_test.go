package speech

import (
	"context"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"

	"github.com/johannSo/claude-call/internal/audio"
)

// These tests need real models. Point CLAUDE_CALL_TEST_MODELS at a models dir
// containing the default models (see internal/models catalog).
func modelsDir(t *testing.T) string {
	d := os.Getenv("CLAUDE_CALL_TEST_MODELS")
	if d == "" {
		t.Skip("CLAUDE_CALL_TEST_MODELS not set")
	}
	return d
}

func normalize(s string) string {
	s = strings.ToLower(s)
	s = strings.Map(func(r rune) rune {
		if strings.ContainsRune(".,!?;:\"'", r) {
			return -1
		}
		return r
	}, s)
	return strings.Join(strings.Fields(s), " ")
}

func TestRoundTripGerman(t *testing.T) {
	dir := modelsDir(t)
	tts, err := NewSherpaPiperTTS(filepath.Join(dir, "vits-piper-de_DE-thorsten-medium"), "piper", 0)
	if err != nil {
		t.Fatal(err)
	}
	defer tts.Close()
	sttDir := filepath.Join(dir, "sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra-int8")
	if _, err := os.Stat(sttDir); err != nil {
		sttDir = filepath.Join(dir, "sherpa-onnx-nemo-parakeet-tdt-0.6b-v3-int8")
	}
	stt, err := NewSherpaTransducerSTT(sttDir, "parakeet")
	if err != nil {
		t.Fatal(err)
	}
	defer stt.Close()

	ctx := context.Background()
	sentences := []string{
		"Hallo, ich habe den Build repariert. Soll ich die Änderungen jetzt committen?",
		"Ja, mach das bitte und schreib mir danach eine kurze Zusammenfassung.",
	}
	for _, s := range sentences {
		t0 := time.Now()
		pcm, rate, err := tts.Synthesize(ctx, s, 1)
		if err != nil {
			t.Fatal(err)
		}
		ttsDur := time.Since(t0)
		pcm16 := audio.Resample(pcm, rate, 16000)
		t1 := time.Now()
		text, err := stt.Transcribe(ctx, pcm16, 16000)
		if err != nil {
			t.Fatal(err)
		}
		audioMs := audio.DurationMs(len(pcm), rate)
		t.Logf("audio=%dms tts=%v stt=%v\n  in:  %q\n  out: %q", audioMs, ttsDur.Round(time.Millisecond), time.Since(t1).Round(time.Millisecond), s, text)
		want := strings.Fields(normalize(s))
		got := normalize(text)
		missing := 0
		for _, w := range want {
			if !strings.Contains(got, w) {
				missing++
			}
		}
		if missing > len(want)/5 {
			t.Errorf("too many words missing (%d/%d)", missing, len(want))
		}
	}
}

func TestVADSegments(t *testing.T) {
	dir := modelsDir(t)
	tts, err := NewSherpaPiperTTS(filepath.Join(dir, "vits-piper-de_DE-thorsten-medium"), "piper", 0)
	if err != nil {
		t.Fatal(err)
	}
	defer tts.Close()
	f := &SileroFactory{Model: filepath.Join(dir, "silero-vad", "silero_vad.onnx")}
	vad, err := f.NewVAD(700)
	if err != nil {
		t.Fatal(err)
	}
	defer vad.Close()

	pcm, rate, _ := tts.Synthesize(context.Background(), "Das ist der erste Satz.", 1)
	speech := audio.Resample(pcm, rate, 16000)
	silence := make([]float32, 16000) // 1 s
	var stream []float32
	stream = append(stream, silence...)
	stream = append(stream, speech...)
	stream = append(stream, silence...)
	stream = append(stream, speech...)
	stream = append(stream, silence...)

	var starts, ends int
	for i := 0; i < len(stream); i += 320 { // 20 ms chunks
		j := min(i+320, len(stream))
		for _, ev := range vad.Feed(stream[i:j]) {
			switch ev.Kind {
			case SpeechStart:
				starts++
			case SpeechEnd:
				ends++
				t.Logf("segment %d ms", audio.DurationMs(len(ev.Samples), 16000))
			}
		}
	}
	if starts != 2 || ends != 2 {
		t.Fatalf("want 2 starts/2 ends, got %d/%d", starts, ends)
	}
}

func TestSplitSentences(t *testing.T) {
	got := SplitSentences("Ok. Ich habe z.B. 3.5 Dateien geändert! Was meinst du? Gut")
	want := []string{"Ok. Ich habe z.B. 3.5 Dateien geändert!", "Was meinst du?", "Gut"}
	if strings.Join(got, "|") != strings.Join(want, "|") {
		t.Fatalf("got %q", got)
	}
}

// Silero keeps state across utterances. Without a fresh detector per turn the
// first word of a later turn was often lost ("Danke, auflegen." → "auflegen.").
func TestVADKeepsFirstWordOfLaterTurns(t *testing.T) {
	dir := modelsDir(t)
	tts, err := NewSherpaPiperTTS(filepath.Join(dir, "vits-piper-de_DE-thorsten-medium"), "piper", 0)
	if err != nil {
		t.Fatal(err)
	}
	defer tts.Close()
	stt, err := NewSherpaTransducerSTT(filepath.Join(dir, "sherpa-onnx-nemo-parakeet-tdt-0.6b-ultra-int8"), "parakeet")
	if err != nil {
		t.Skip("parakeet ultra not installed")
	}
	defer stt.Close()
	f := &SileroFactory{Model: filepath.Join(dir, "silero-vad", "silero_vad.onnx")}
	ctx := context.Background()
	say := func(s string) []float32 {
		pcm, rate, err := tts.Synthesize(ctx, s, 1)
		if err != nil {
			t.Fatal(err)
		}
		return audio.Resample(pcm, rate, 48000)
	}
	first, second := say("Ja, alles funktioniert im Container."), say("Danke, auflegen.")

	for off := 0; off < 1536; off += 96 { // shift the second turn by 0–32 ms (one VAD window)
		var stream []float32
		stream = append(stream, make([]float32, 48000*3)...)
		stream = append(stream, first...)
		stream = append(stream, make([]float32, 48000*6+off)...)
		stream = append(stream, second...)
		stream = append(stream, make([]float32, 48000*2)...)

		enc, _ := audio.NewOpusEncoder(48000)
		dec, _ := audio.NewOpusDecoder(16000)
		vad, err := f.NewVAD(700)
		if err != nil {
			t.Fatal(err)
		}
		var segs [][]float32
		for i := 0; i+960 <= len(stream); i += 960 { // 20 ms phone frames
			pkt, _ := enc.Encode(stream[i : i+960])
			pcm, _ := dec.Decode(pkt)
			for _, ev := range vad.Feed(pcm) {
				if ev.Kind == SpeechEnd {
					segs = append(segs, ev.Samples)
				}
			}
		}
		vad.Close()
		if len(segs) != 2 {
			t.Fatalf("offset %d: want 2 segments, got %d", off, len(segs))
		}
		text, _ := stt.Transcribe(ctx, segs[1], 16000)
		if !strings.HasPrefix(strings.ToLower(text), "danke") {
			t.Errorf("offset %d: second turn lost its first word: %q", off, text)
		}
	}
}
