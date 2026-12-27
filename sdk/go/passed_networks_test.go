package kiln

import (
	"encoding/json"
	"fmt"
	"net/netip"
	"os"
	"reflect"
	"strings"
	"testing"
)

func TestANewAndARestoredVMGetNetworks(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 201, vmDocument("[]") })
	var files []*os.File
	for range 4 {
		file, err := os.CreateTemp(t.TempDir(), "")
		if err != nil {
			t.Fatal(err)
		}
		defer file.Close()
		files = append(files, file)
	}
	kernel := int(files[0].Fd())
	network := ChildNetwork{
		Device: files[1], Rules: files[2], OtherQueues: files[3:], MTU: 1500,
		Address: netip.MustParseAddr("10.1.2.3"),
	}
	option := WithNetwork("net0", network)
	spec := Spec{Boot: Boot{Kernel: fmt.Sprintf("/dev/fd/%d", kernel)}}
	if _, err := client.Run(t.Context(), spec, option); err != nil {
		t.Fatal(err)
	}
	if _, err := client.Restore(t.Context(), "/snapshot", option); err != nil {
		t.Fatal(err)
	}
	// The numbers are in the same order as the files.
	for index, first := range []int{kernel + 1, 0} {
		request := requests()[index]
		var got struct{ Networks map[string]newNetwork }
		if err := json.Unmarshal([]byte(request.body), &got); err != nil {
			t.Fatal(err)
		}
		want := newNetwork{
			Device: passedFile{first}, Rules: &passedFile{first + 1}, MTU: 1500,
			OtherQueues: []passedFile{{first + 2}}, Address: network.Address,
		}
		if !reflect.DeepEqual(got.Networks["net0"], want) {
			t.Errorf("got %s", request.body)
		}
		sent := files[index:]
		if len(request.files) != len(sent) {
			t.Fatalf("got %d files", len(request.files))
		}
		for position, file := range sent {
			want, _ := file.Stat()
			if got, err := request.files[position].Stat(); err != nil || !os.SameFile(got, want) {
				t.Errorf("file %d: got %v, %v", position, got, err)
			}
		}
	}
	_, err := client.Create(t.Context(), spec, WithNetwork("net0", ChildNetwork{Tap: "tap0"}))
	if err == nil || !strings.Contains(err.Error(), "network card net0") {
		t.Errorf("got %v", err)
	}
}
