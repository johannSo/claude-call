package audio

/*
#cgo pkg-config: opus
#include <opus.h>
#include <stdlib.h>

static int hl_enc_ctl_bitrate(OpusEncoder *e, opus_int32 v) { return opus_encoder_ctl(e, OPUS_SET_BITRATE(v)); }
static int hl_enc_ctl_signal_voice(OpusEncoder *e) { return opus_encoder_ctl(e, OPUS_SET_SIGNAL(OPUS_SIGNAL_VOICE)); }
static int hl_enc_ctl_fec(OpusEncoder *e, opus_int32 v) { return opus_encoder_ctl(e, OPUS_SET_INBAND_FEC(v)); }
*/
import "C"

import (
	"errors"
	"fmt"
	"runtime"
	"unsafe"
)

// OpusEncoder is a minimal mono float32 Opus encoder.
type OpusEncoder struct {
	p    *C.OpusEncoder
	rate int
}

// OpusDecoder is a minimal mono float32 Opus decoder.
type OpusDecoder struct {
	p    *C.OpusDecoder
	rate int
}

func opusErr(code C.int) error {
	return fmt.Errorf("opus: %s", C.GoString(C.opus_strerror(code)))
}

// NewOpusEncoder creates a VoIP-tuned mono encoder. rate must be 8000, 12000, 16000, 24000 or 48000.
func NewOpusEncoder(rate int) (*OpusEncoder, error) {
	var e C.int
	p := C.opus_encoder_create(C.opus_int32(rate), 1, C.OPUS_APPLICATION_VOIP, &e)
	if e != C.OPUS_OK {
		return nil, opusErr(e)
	}
	C.hl_enc_ctl_bitrate(p, 32000)
	C.hl_enc_ctl_signal_voice(p)
	C.hl_enc_ctl_fec(p, 1)
	enc := &OpusEncoder{p: p, rate: rate}
	runtime.SetFinalizer(enc, func(x *OpusEncoder) { x.Close() })
	return enc, nil
}

// Encode encodes exactly one frame (2.5–60 ms of samples).
func (e *OpusEncoder) Encode(pcm []float32) ([]byte, error) {
	if e.p == nil {
		return nil, errors.New("opus: encoder closed")
	}
	if len(pcm) == 0 {
		return nil, errors.New("opus: empty frame")
	}
	out := make([]byte, 1500)
	n := C.opus_encode_float(e.p, (*C.float)(unsafe.Pointer(&pcm[0])), C.int(len(pcm)),
		(*C.uchar)(unsafe.Pointer(&out[0])), C.opus_int32(len(out)))
	if n < 0 {
		return nil, opusErr(n)
	}
	return out[:n], nil
}

func (e *OpusEncoder) Close() {
	if e.p != nil {
		C.opus_encoder_destroy(e.p)
		e.p = nil
	}
}

// NewOpusDecoder creates a mono decoder that outputs at rate (Opus resamples internally).
func NewOpusDecoder(rate int) (*OpusDecoder, error) {
	var e C.int
	p := C.opus_decoder_create(C.opus_int32(rate), 1, &e)
	if e != C.OPUS_OK {
		return nil, opusErr(e)
	}
	d := &OpusDecoder{p: p, rate: rate}
	runtime.SetFinalizer(d, func(x *OpusDecoder) { x.Close() })
	return d, nil
}

// Decode decodes one packet. A nil packet runs packet-loss concealment for 20 ms.
func (d *OpusDecoder) Decode(packet []byte) ([]float32, error) {
	if d.p == nil {
		return nil, errors.New("opus: decoder closed")
	}
	maxSamples := d.rate * 120 / 1000
	out := make([]float32, maxSamples)
	var n C.int
	if len(packet) == 0 {
		n = C.opus_decode_float(d.p, nil, 0, (*C.float)(unsafe.Pointer(&out[0])), C.int(d.rate/50), 0)
	} else {
		n = C.opus_decode_float(d.p, (*C.uchar)(unsafe.Pointer(&packet[0])), C.opus_int32(len(packet)),
			(*C.float)(unsafe.Pointer(&out[0])), C.int(maxSamples), 0)
	}
	if n < 0 {
		return nil, opusErr(n)
	}
	return out[:n], nil
}

func (d *OpusDecoder) Close() {
	if d.p != nil {
		C.opus_decoder_destroy(d.p)
		d.p = nil
	}
}
