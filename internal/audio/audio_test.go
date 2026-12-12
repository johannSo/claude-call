package audio

import (
	"math"
	"testing"
)

func sine(freq float64, rate, n int) []float32 {
	out := make([]float32, n)
	for i := range out {
		out[i] = float32(0.5 * math.Sin(2*math.Pi*freq*float64(i)/float64(rate)))
	}
	return out
}

func rms(x []float32) float64 {
	var s float64
	for _, v := range x {
		s += float64(v) * float64(v)
	}
	return math.Sqrt(s / float64(len(x)))
}

func TestResamplePreservesTone(t *testing.T) {
	in := sine(440, 22050, 22050)
	out := Resample(in, 22050, 48000)
	if len(out) != 48000 {
		t.Fatalf("len %d", len(out))
	}
	// Compare against an ideal 440 Hz sine at 48k in the middle (skip edges).
	ref := sine(440, 48000, 48000)
	var errSum float64
	for i := 1000; i < 47000; i++ {
		d := float64(out[i] - ref[i])
		errSum += d * d
	}
	if e := math.Sqrt(errSum / 46000); e > 0.01 {
		t.Fatalf("resample error too high: %f", e)
	}
}

func TestOpusRoundTrip(t *testing.T) {
	enc, err := NewOpusEncoder(48000)
	if err != nil {
		t.Fatal(err)
	}
	dec, err := NewOpusDecoder(16000)
	if err != nil {
		t.Fatal(err)
	}
	in := sine(300, 48000, 48000)
	var out []float32
	for i := 0; i+960 <= len(in); i += 960 {
		pkt, err := enc.Encode(in[i : i+960])
		if err != nil {
			t.Fatal(err)
		}
		pcm, err := dec.Decode(pkt)
		if err != nil {
			t.Fatal(err)
		}
		if len(pcm) != 320 {
			t.Fatalf("decoded %d samples, want 320", len(pcm))
		}
		out = append(out, pcm...)
	}
	if r := rms(out[3200:]); r < 0.25 || r > 0.45 {
		t.Fatalf("unexpected rms after opus round trip: %f", r)
	}
	plc, err := dec.Decode(nil)
	if err != nil || len(plc) != 320 {
		t.Fatalf("plc: %v %d", err, len(plc))
	}
}

func TestWAVRoundTrip(t *testing.T) {
	in := sine(440, 16000, 1600)
	b := EncodeWAV(in, 16000)
	out, rate, err := DecodeWAV(b)
	if err != nil || rate != 16000 || len(out) != len(in) {
		t.Fatalf("%v %d %d", err, rate, len(out))
	}
}
