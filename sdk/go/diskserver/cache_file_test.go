package diskserver

import (
	"context"
	"strings"
	"testing"
)

func TestALostCacheFileEndsAllConnections(t *testing.T) {
	source := numbered(3)
	content := make(chan []byte)
	source.Fetch = func(context.Context, int) ([]byte, error) { return <-content, nil }
	source.IsReady = func(index int) bool { return index == 0 }
	image := imageOf(t, source)
	waiting, idle := attach(t, image), attach(t, image)
	for _, kiln := range []*fakeKiln{waiting, idle} {
		kiln.hearReady(1)
	}
	waiting.want(1, 1)
	image.cache.lost.Store(true)
	content <- piece(1)
	for _, kiln := range []*fakeKiln{waiting, idle} {
		failed := kiln.Hear().Failed
		if failed == nil || !strings.Contains(failed.Message, errCacheLost.Error()) {
			t.Errorf("got %+v", failed)
		}
	}
}
