// Package audio holds codec, resampling and WAV helpers.
package audio

import (
	"bytes"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"math"
)

// Resample converts mono float32 PCM between sample rates with a windowed-sinc
// (Kaiser) interpolator. It is meant for whole utterances, not tiny chunks.
func Resample(in []float32, from, to int) []float32 {
	if from == to || len(in) == 0 {
		out := make([]float32, len(in))
		copy(out, in)
		return out
	}
	const halfWidth = 16
	ratio := float64(to) / float64(from)
	cutoff := math.Min(1, ratio) * 0.95
	outLen := int(math.Round(float64(len(in)) * ratio))
	out := make([]float32, outLen)
	beta := 8.6
	i0b := besselI0(beta)
	step := float64(from) / float64(to)
	for n := 0; n < outLen; n++ {
		t := float64(n) * step
		center := int(math.Floor(t))
		var acc, norm float64
		for k := center - halfWidth + 1; k <= center+halfWidth; k++ {
			if k < 0 || k >= len(in) {
				continue
			}
			x := t - float64(k)
			w := kaiser(x/float64(halfWidth), beta, i0b)
			s := cutoff * sinc(cutoff*x) * w
			acc += float64(in[k]) * s
			norm += s
		}
		if norm != 0 {
			acc /= norm
		}
		out[n] = float32(acc)
	}
	return out
}

func sinc(x float64) float64 {
	if x == 0 {
		return 1
	}
	px := math.Pi * x
	return math.Sin(px) / px
}

func kaiser(x, beta, i0b float64) float64 {
	if x < -1 || x > 1 {
		return 0
	}
	return besselI0(beta*math.Sqrt(1-x*x)) / i0b
}

func besselI0(x float64) float64 {
	sum, term := 1.0, 1.0
	for k := 1; k < 50; k++ {
		term *= (x / (2 * float64(k))) * (x / (2 * float64(k)))
		sum += term
		if term < 1e-12*sum {
			break
		}
	}
	return sum
}

// FloatToPCM16 converts float32 samples to little-endian 16-bit PCM bytes.
func FloatToPCM16(in []float32) []byte {
	b := make([]byte, len(in)*2)
	for i, s := range in {
		v := s * 32767
		if v > 32767 {
			v = 32767
		} else if v < -32768 {
			v = -32768
		}
		binary.LittleEndian.PutUint16(b[i*2:], uint16(int16(v)))
	}
	return b
}

// PCM16ToFloat converts little-endian 16-bit PCM bytes to float32 samples.
func PCM16ToFloat(b []byte) []float32 {
	out := make([]float32, len(b)/2)
	for i := range out {
		out[i] = float32(int16(binary.LittleEndian.Uint16(b[i*2:]))) / 32768
	}
	return out
}

// EncodeWAV writes mono 16-bit PCM WAV.
func EncodeWAV(samples []float32, rate int) []byte {
	data := FloatToPCM16(samples)
	var buf bytes.Buffer
	buf.WriteString("RIFF")
	binary.Write(&buf, binary.LittleEndian, uint32(36+len(data)))
	buf.WriteString("WAVEfmt ")
	binary.Write(&buf, binary.LittleEndian, uint32(16))
	binary.Write(&buf, binary.LittleEndian, uint16(1))
	binary.Write(&buf, binary.LittleEndian, uint16(1))
	binary.Write(&buf, binary.LittleEndian, uint32(rate))
	binary.Write(&buf, binary.LittleEndian, uint32(rate*2))
	binary.Write(&buf, binary.LittleEndian, uint16(2))
	binary.Write(&buf, binary.LittleEndian, uint16(16))
	buf.WriteString("data")
	binary.Write(&buf, binary.LittleEndian, uint32(len(data)))
	buf.Write(data)
	return buf.Bytes()
}

// DecodeWAV reads a 16-bit or float32 PCM WAV and returns mono samples (channels averaged).
func DecodeWAV(b []byte) ([]float32, int, error) {
	r := bytes.NewReader(b)
	var hdr [12]byte
	if _, err := io.ReadFull(r, hdr[:]); err != nil {
		return nil, 0, err
	}
	if string(hdr[0:4]) != "RIFF" || string(hdr[8:12]) != "WAVE" {
		return nil, 0, errors.New("wav: not a RIFF/WAVE file")
	}
	var format, channels, bits uint16
	var rate uint32
	for {
		var id [4]byte
		var size uint32
		if _, err := io.ReadFull(r, id[:]); err != nil {
			return nil, 0, errors.New("wav: no data chunk")
		}
		if err := binary.Read(r, binary.LittleEndian, &size); err != nil {
			return nil, 0, err
		}
		switch string(id[:]) {
		case "fmt ":
			chunk := make([]byte, size)
			if _, err := io.ReadFull(r, chunk); err != nil {
				return nil, 0, err
			}
			format = binary.LittleEndian.Uint16(chunk[0:])
			channels = binary.LittleEndian.Uint16(chunk[2:])
			rate = binary.LittleEndian.Uint32(chunk[4:])
			bits = binary.LittleEndian.Uint16(chunk[14:])
			if format == 0xFFFE && size >= 26 { // WAVE_FORMAT_EXTENSIBLE
				format = binary.LittleEndian.Uint16(chunk[24:])
			}
		case "data":
			if channels == 0 {
				return nil, 0, errors.New("wav: data before fmt")
			}
			if size == 0xFFFFFFFF || int64(size) > int64(r.Len()) { // streamed WAVs
				size = uint32(r.Len())
			}
			data := make([]byte, size)
			if _, err := io.ReadFull(r, data); err != nil {
				return nil, 0, err
			}
			var mono []float32
			ch := int(channels)
			switch {
			case format == 1 && bits == 16:
				all := PCM16ToFloat(data)
				mono = mixDown(all, ch)
			case format == 3 && bits == 32:
				all := make([]float32, len(data)/4)
				for i := range all {
					all[i] = math.Float32frombits(binary.LittleEndian.Uint32(data[i*4:]))
				}
				mono = mixDown(all, ch)
			default:
				return nil, 0, fmt.Errorf("wav: unsupported format %d/%d bit", format, bits)
			}
			return mono, int(rate), nil
		default:
			if _, err := r.Seek(int64(size+size%2), io.SeekCurrent); err != nil {
				return nil, 0, err
			}
		}
	}
}

func mixDown(all []float32, ch int) []float32 {
	if ch <= 1 {
		return all
	}
	out := make([]float32, len(all)/ch)
	for i := range out {
		var s float32
		for c := 0; c < ch; c++ {
			s += all[i*ch+c]
		}
		out[i] = s / float32(ch)
	}
	return out
}

// DurationMs returns the duration of n samples at rate.
func DurationMs(n, rate int) int { return n * 1000 / rate }
