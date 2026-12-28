package diskserver

import (
	"context"
	"errors"
	"fmt"
	"io"
	"strings"
	"testing"
)

func TestTheVMHearsWhyItGetsNoDisk(t *testing.T) {
	image := imageOf(t, numbered(2))
	broken := errors.New("the store is gone")
	for name, test := range map[string]struct {
		image   *Image
		opening error
		say     []string
		failure string
	}{
		"open fails": {opening: broken, say: []string{helloImage}, failure: "the store is gone"},
		"the store disconnects": {opening: fmt.Errorf("read the manifest: %w", io.EOF),
			say: []string{helloImage}, failure: "read the manifest: EOF"},
		"no image": {say: []string{helloImage}, failure: `the image "debian" does not exist`},
		"no hello": {say: []string{`{"want":{"position":0,"size":4096}}`}, failure: "not `hello`"},
		"a later version": {say: []string{`{"hello":{"versions":[2],"image":"debian"}}`},
			failure: "only 1"},
		"no JSON":       {say: []string{`hello`}, failure: "invalid message"},
		"a new message": {say: []string{`{"goodbye":{}}`}, failure: "unknown message"},
		"hello again":   {image: image, say: []string{helloImage, helloImage}, failure: "second `hello`"},
		"half a piece": {image: image, say: []string{helloImage, `{"want":{"position":0,"size":2048}}`},
			failure: "2048 bytes at 0 is invalid"},
		"between pieces": {image: image, say: []string{helloImage, `{"want":{"position":512,"size":4096}}`},
			failure: "4096 bytes at 512 is invalid"},
		"nothing": {image: image, say: []string{helloImage, `{"want":{"position":0,"size":0}}`},
			failure: "0 bytes at 0 is invalid"},
		"beyond the end": {image: image, say: []string{helloImage, `{"want":{"position":8192,"size":4096}}`},
			failure: "4096 bytes at 8192 is invalid"},
		"far beyond the end": {image: image,
			say:     []string{helloImage, `{"want":{"position":4096,"size":9223372036854771712}}`},
			failure: "at 4096 is invalid"},
		"a failure": {image: image, say: []string{helloImage, `{"failed":{"message":"no memory"}}`},
			failure: "Kiln failed: no memory"},
	} {
		t.Run(name, func(t *testing.T) {
			kiln := connect(t, t.Context(), &Server{
				Open: func(context.Context, string) (*Image, error) { return test.image, test.opening },
			})
			for _, message := range test.say {
				kiln.Say("%s", message)
			}
			answer := kiln.Hear()
			if answer.Welcome != nil {
				answer = kiln.Hear()
			}
			if answer.Failed == nil || !strings.Contains(answer.Failed.Message, test.failure) {
				t.Errorf("the VM received %+v", answer.Failed)
			}
			if err := kiln.End(); err == nil || !strings.Contains(err.Error(), test.failure) {
				t.Errorf("the server returned %v", err)
			}
		})
	}
}

func TestOpeningStopsWhenTheVMIsGone(t *testing.T) {
	kiln := connect(t, t.Context(), &Server{Open: func(ctx context.Context, _ string) (*Image, error) {
		<-ctx.Done()
		return nil, ctx.Err()
	}})
	kiln.Say(helloImage)
	kiln.Disconnect()
	if err := kiln.End(); err != nil {
		t.Error(err)
	}
}

func TestAServerThatStopsReportsNoFailure(t *testing.T) {
	ctx, cancel := context.WithCancel(t.Context())
	kiln := connect(t, ctx, serving(imageOf(t, numbered(2))))
	kiln.Say(helloImage)
	if answer := kiln.Hear(); answer.Welcome == nil {
		t.Fatalf("got %+v", answer)
	}
	cancel()
	if err := kiln.End(); err != nil {
		t.Error(err)
	}
	// Kiln connects to the next server.
	kiln.HearNothing()
}
