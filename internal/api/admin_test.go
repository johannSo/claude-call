package api

import (
	"testing"

	"github.com/johannSo/claude-call/internal/store"
)

func TestCountDevices(t *testing.T) {
	devs := []*store.Device{
		{Kind: store.KindAndroid, PushEndpoint: "https://push.example/a", PushStatus: "ok"},
		{Kind: store.KindAndroid, PushEndpoint: "https://push.example/b", PushStatus: "gone"},
		{Kind: store.KindAndroid},
		{Kind: store.KindDesktop},
		{Kind: store.KindDesktop},
	}
	withPush, canRing := countDevices(devs)
	if withPush != 1 || canRing != 3 {
		t.Fatalf("with push %d, can ring %d; want 1 and 3", withPush, canRing)
	}
}
