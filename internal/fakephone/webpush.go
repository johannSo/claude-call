package fakephone

import (
	"crypto/aes"
	"crypto/cipher"
	"crypto/ecdh"
	"crypto/hkdf"
	"crypto/rand"
	"crypto/sha256"
	"encoding/base64"
	"encoding/binary"
	"errors"
)

// PushKeys is the receiver side of an RFC 8291 Web Push subscription
// (what UnifiedPush connector v3 generates on Android).
type PushKeys struct {
	priv *ecdh.PrivateKey
	auth []byte
}

func NewPushKeys() (*PushKeys, error) {
	priv, err := ecdh.P256().GenerateKey(rand.Reader)
	if err != nil {
		return nil, err
	}
	auth := make([]byte, 16)
	rand.Read(auth)
	return &PushKeys{priv: priv, auth: auth}, nil
}

func (k *PushKeys) P256dh() string {
	return base64.RawURLEncoding.EncodeToString(k.priv.PublicKey().Bytes())
}
func (k *PushKeys) Auth() string { return base64.RawURLEncoding.EncodeToString(k.auth) }

// Decrypt decodes an aes128gcm (RFC 8188) body encrypted per RFC 8291.
func (k *PushKeys) Decrypt(body []byte) ([]byte, error) {
	if len(body) < 21 {
		return nil, errors.New("webpush: body too short")
	}
	salt := body[:16]
	rs := binary.BigEndian.Uint32(body[16:20])
	idlen := int(body[20])
	if len(body) < 21+idlen || rs < 18 {
		return nil, errors.New("webpush: bad header")
	}
	asPubBytes := body[21 : 21+idlen]
	ciphertext := body[21+idlen:]
	asPub, err := ecdh.P256().NewPublicKey(asPubBytes)
	if err != nil {
		return nil, err
	}
	shared, err := k.priv.ECDH(asPub)
	if err != nil {
		return nil, err
	}
	uaPub := k.priv.PublicKey().Bytes()
	keyInfo := append(append([]byte("WebPush: info\x00"), uaPub...), asPubBytes...)
	ikm, err := hkdf.Key(sha256.New, shared, k.auth, string(keyInfo), 32)
	if err != nil {
		return nil, err
	}
	cek, err := hkdf.Key(sha256.New, ikm, salt, "Content-Encoding: aes128gcm\x00", 16)
	if err != nil {
		return nil, err
	}
	nonce, err := hkdf.Key(sha256.New, ikm, salt, "Content-Encoding: nonce\x00", 12)
	if err != nil {
		return nil, err
	}
	block, err := aes.NewCipher(cek)
	if err != nil {
		return nil, err
	}
	gcm, err := cipher.NewGCM(block)
	if err != nil {
		return nil, err
	}
	if len(ciphertext) > int(rs) {
		return nil, errors.New("webpush: multi-record messages not supported")
	}
	plain, err := gcm.Open(nil, nonce, ciphertext, nil)
	if err != nil {
		return nil, err
	}
	// Strip padding: data || 0x02 || 0x00*
	i := len(plain) - 1
	for i >= 0 && plain[i] == 0 {
		i--
	}
	if i < 0 || plain[i] != 2 {
		return nil, errors.New("webpush: bad padding delimiter")
	}
	return plain[:i], nil
}
