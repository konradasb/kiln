package kiln

import (
	"errors"
	"fmt"
	"io/fs"
	"os"
	"path/filepath"
	"regexp"
	"strconv"
	"strings"
)

// pciAddress matches the address of a PCI device: an optional domain, and the
// rest.
var pciAddress = regexp.MustCompile(`^(?:([0-9a-f]{4,8}):)?([0-9a-f]{2}:[01][0-9a-f]\.[0-7])$`)

// vfioFiles are the paths of the files for a PCI device of the host.
type vfioFiles struct {
	// device is the file of the device, or that of its IOMMU group.
	device string

	// memory is the file for the memory that the device can access.
	memory string

	// group is the number of the IOMMU group, or nil if device is the file of the
	// device itself.
	group *int
}

// findVFIOFiles finds the files for the device at this PCI address. VFIO has two
// interfaces: the newer one has a file for each device, and the older one has a
// file for each IOMMU group. The newer one takes precedence, as in Kiln itself.
// The directory root contains "sys" and "dev".
func findVFIOFiles(root, address string) (vfioFiles, error) {
	address, err := canonicalPCIAddress(address)
	if err != nil {
		return vfioFiles{}, err
	}
	device := filepath.Join(root, "sys/bus/pci/devices", address)
	if _, err := os.Stat(device); err != nil {
		return vfioFiles{}, fmt.Errorf("the host has no PCI device %s: %w", address, ErrHostDeviceNotFound)
	}
	names, _ := filepath.Glob(filepath.Join(device, "vfio-dev", "*"))
	driver, _ := os.Readlink(filepath.Join(device, "driver"))
	if len(names) == 0 && filepath.Base(driver) != "vfio-pci" {
		return vfioFiles{}, fmt.Errorf("the PCI device %s is not bound to vfio-pci: %w", address, ErrHostDeviceNotReady)
	}
	exists := func(path string) bool {
		_, err := os.Stat(path)
		return !errors.Is(err, fs.ErrNotExist)
	}
	directory := filepath.Join(root, "dev")
	if len(names) > 0 {
		own := filepath.Join(directory, "vfio/devices", filepath.Base(names[0]))
		memory := filepath.Join(directory, "iommu")
		if exists(own) && exists(memory) {
			return vfioFiles{device: own, memory: memory}, nil
		}
	}
	target, _ := os.Readlink(filepath.Join(device, "iommu_group"))
	group, err := strconv.Atoi(filepath.Base(target))
	if err != nil {
		return vfioFiles{}, fmt.Errorf("the PCI device %s has no IOMMU group: %w", address, ErrHostDeviceNotReady)
	}
	return vfioFiles{
		device: filepath.Join(directory, "vfio", strconv.Itoa(group)),
		memory: filepath.Join(directory, "vfio/vfio"),
		group:  &group,
	}, nil
}

// canonicalPCIAddress returns an address in the form of Linux, with a domain of
// at least four digits.
func canonicalPCIAddress(address string) (string, error) {
	parts := pciAddress.FindStringSubmatch(strings.ToLower(address))
	if parts == nil {
		return "", fmt.Errorf("%q is not the address of a PCI device, such as 0000:01:00.0: %w",
			address, ErrInvalidValue)
	}
	// Without a domain, the text is empty, and the domain is 0.
	domain, _ := strconv.ParseUint(parts[1], 16, 32)
	return fmt.Sprintf("%04x:%s", domain, parts[2]), nil
}
