package kiln

import (
	"errors"
	"fmt"
	"os"
	"path/filepath"
	"slices"
	"strings"
	"testing"
)

func TestAnOldProcessGetsNoFilesOfVhostNet(t *testing.T) {
	for _, test := range []struct {
		api     string
		accepts bool
	}{{"1.3", false}, {"1.4", true}, {"1.10", true}, {"10", false}} {
		client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
			if !strings.HasSuffix(request.line, "/v1/version") {
				t.Error(request.line)
			}
			return 200, fmt.Sprintf(`{"version":"1.0.1","api":%q}`, test.api)
		})
		plain := Spec{Networks: []Network{{ID: "net0"}}}
		if err := client.omitUnacceptedVhost(t.Context(), &plain); err != nil || len(requests()) != 0 {
			t.Error(err, len(requests()))
		}
		spec := Spec{Networks: []Network{{ID: "net0"}, {ID: "net1", Vhost: true}}}
		if err := client.omitUnacceptedVhost(t.Context(), &spec); err != nil {
			t.Fatal(err)
		}
		if spec.Networks[1].Vhost != test.accepts {
			t.Errorf("%q: got %v", test.api, spec.Networks[1].Vhost)
		}
	}
}

func TestAForkAsksForTheVersionIfACardHasVhost(t *testing.T) {
	directory := scratch(t)
	device, err := os.Create(filepath.Join(directory, "tap"))
	if err != nil {
		t.Fatal(err)
	}
	defer device.Close()
	child := Child{Name: "a", Socket: filepath.Join(directory, "a.sock"),
		Networks: map[string]ChildNetwork{"net0": {Device: device}}}
	for _, vhost := range []bool{false, true} {
		client, requests := fakeKiln(t, func(request fakeRequest) (int, string) {
			switch request.line {
			case "GET /v1/vms/web":
				return 200, fmt.Sprintf(`{"name":"web","state":"running","process":{"id":7},
					"spec":{"networks":[{"id":"net0","tap":"tap0","vhost":%v}]}}`, vhost)
			case "GET /v1/version":
				return 200, `{"version":"1.0.1","api":"1.3"}`
			}
			return 404, notFound
		})
		if _, err := client.Fork(t.Context(), "web", []Child{child}); !errors.Is(err, ErrVMNotFound) {
			t.Error(err)
		}
		asked := func(request fakeRequest) bool { return request.line == "GET /v1/version" }
		if slices.ContainsFunc(requests(), asked) != vhost {
			t.Errorf("%v: got %v", vhost, requests())
		}
	}
}

func TestTheNumberOfQueuesIsLimited(t *testing.T) {
	path := filepath.Join(scratch(t), "vhost-net")
	if err := os.WriteFile(path, nil, 0o600); err != nil {
		t.Fatal(err)
	}
	for count, isValid := range map[int]bool{1: true, 2: true, maxPassedFiles + 1: false} {
		files, err := openRepeatedly(path, count)
		for _, file := range files {
			file.Close()
		}
		if (err == nil) != isValid || isValid && len(files) != count {
			t.Errorf("%d queues: got %d files, %v", count, len(files), err)
		}
	}
}
