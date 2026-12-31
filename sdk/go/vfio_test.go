package kiln

import (
	"errors"
	"os"
	"path/filepath"
	"strings"
	"testing"
)

func TestTheFilesOfAHostDeviceAreFound(t *testing.T) {
	root := t.TempDir()
	directory := func(path string) {
		if err := os.MkdirAll(filepath.Join(root, path), 0o700); err != nil {
			t.Fatal(err)
		}
	}
	link := func(target, path string) {
		if err := os.Symlink(target, filepath.Join(root, path)); err != nil {
			t.Fatal(err)
		}
	}
	const device = "sys/bus/pci/devices/0000:01:00.0"
	find := func(address string) (vfioFiles, error) { return findVFIOFiles(root, address) }
	if _, err := find("01:00.0"); !errors.Is(err, ErrHostDeviceNotFound) {
		t.Error(err)
	}
	directory(device)
	if _, err := find("01:00.0"); !errors.Is(err, ErrHostDeviceNotReady) {
		t.Error(err)
	}
	link("../../drivers/vfio-pci", device+"/driver")
	if _, err := find("01:00.0"); !errors.Is(err, ErrHostDeviceNotReady) {
		t.Error(err)
	}
	link("../../kernel/iommu_groups/7", device+"/iommu_group")
	directory(device + "/vfio-dev/vfio3")
	files, err := find("0000:01:00.0")
	if err != nil || files.group == nil || *files.group != 7 {
		t.Fatal(files, err)
	}
	if files.device != filepath.Join(root, "dev/vfio/7") || files.memory != filepath.Join(root, "dev/vfio/vfio") {
		t.Error(files)
	}
	directory("dev/vfio/devices/vfio3")
	directory("dev/iommu")
	files, err = find("01:00.0")
	if err != nil || files.group != nil {
		t.Fatal(files, err)
	}
	if files.device != filepath.Join(root, "dev/vfio/devices/vfio3") || files.memory != filepath.Join(root, "dev/iommu") {
		t.Error(files)
	}
}

func TestAPCIAddressHasOneCanonicalText(t *testing.T) {
	for text, expected := range map[string]string{
		"0000:01:00.0":     "0000:01:00.0",
		"01:00.0":          "0000:01:00.0",
		"00000000:01:00.0": "0000:01:00.0",
		"0000:C1:1F.7":     "0000:c1:1f.7",
		"10000:e1:00.0":    "10000:e1:00.0",
	} {
		root := t.TempDir()
		if err := os.MkdirAll(filepath.Join(root, "sys/bus/pci/devices", expected), 0o700); err != nil {
			t.Fatal(err)
		}
		// The device exists, but has no driver. The file system of macOS ignores the
		// case, but the error contains the address.
		_, err := findVFIOFiles(root, text)
		if !errors.Is(err, ErrHostDeviceNotReady) || !strings.Contains(err.Error(), " "+expected+" ") {
			t.Errorf("%s: got %v", text, err)
		}
	}
	for _, text := range []string{
		"", "01:00", "1:00.0", "01:20.0", "01:00.8", "+1:00.0", "000:01:00.0", "0000:01:00.00",
		"0:0000:01:00.0", "0000:01:00.0/../../x", "eth0",
	} {
		if _, err := findVFIOFiles(t.TempDir(), text); !errors.Is(err, ErrInvalidValue) {
			t.Errorf("%q: got %v", text, err)
		}
	}
}

func TestAnAbsentHostDeviceIsReportedWithoutARequest(t *testing.T) {
	client, requests := fakeKiln(t, func(fakeRequest) (int, string) { return 201, vmDocument("[]") })
	_, err := client.AddHostDevice(t.Context(), "web", HostDevice{ID: "nic", Address: "ffff:ff:1f.7"})
	if !errors.Is(err, ErrHostDeviceNotFound) || len(requests()) != 0 {
		t.Error(err, len(requests()))
	}
}
