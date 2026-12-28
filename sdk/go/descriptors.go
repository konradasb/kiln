package kiln

import (
	"maps"
	"slices"
	"strconv"
	"strings"
)

// descriptorDirectory is the directory of the paths that refer to file
// descriptors.
const descriptorDirectory = "/dev/fd/"

// descriptors returns the file descriptors that a request refers to as
// "/dev/fd/N", or as "/dev/fd/N/NAME" for a file in an open directory, in the
// order in which Kiln expects the open files.
func (r createVM) descriptors() []int {
	var paths []string
	if r.Spec != nil {
		paths = r.Spec.paths()
	}
	if r.Snapshot != nil {
		paths = append(r.Snapshot.Overrides.paths(), r.Snapshot.Path)
		paths = append(paths, r.Snapshot.Parents...)
		paths = slices.AppendSeq(paths, maps.Values(r.Snapshot.Files))
		paths = append(paths, r.Snapshot.Memory.Socket)
	}
	var numbers []int
	for _, path := range paths {
		rest, isDescriptor := strings.CutPrefix(path, descriptorDirectory)
		digits, _, _ := strings.Cut(rest, "/")
		number, err := strconv.ParseUint(digits, 10, 31)
		// Kiln accepts only the canonical form of a number.
		if isDescriptor && err == nil && strconv.FormatUint(number, 10) == digits {
			numbers = append(numbers, int(number))
		}
	}
	slices.Sort(numbers)
	return slices.Compact(numbers)
}

// paths returns all fields of a spec that can refer to an open file.
func (s *Spec) paths() []string {
	paths := []string{s.Boot.Kernel, s.Boot.Firmware, s.Boot.Initramfs, s.Serial.Path}
	for _, disk := range s.Disks {
		paths = append(paths, disk.Path, disk.Overlay, disk.TemporaryOverlay)
		paths = append(paths, disk.Layers...)
	}
	for _, network := range s.Networks {
		paths = append(paths, network.Tap, network.Socket)
	}
	for _, share := range s.Shares {
		paths = append(paths, share.Path)
	}
	for _, device := range s.VhostUser {
		paths = append(paths, device.Socket)
	}
	for _, device := range s.Pmem {
		paths = append(paths, device.Path)
	}
	if s.Vsock != nil {
		paths = append(paths, s.Vsock.Socket)
		paths = slices.AppendSeq(paths, maps.Values(s.Vsock.HostPorts))
	}
	return paths
}

// paths returns all fields of overrides that can refer to an open file.
func (o *Overrides) paths() []string {
	paths := []string{o.Boot.Kernel, o.Boot.Firmware, o.Boot.Initramfs, o.Serial.Path}
	for _, disk := range o.Disks {
		paths = append(paths, disk.Path, disk.Overlay, disk.TemporaryOverlay)
		paths = append(paths, disk.Layers...)
	}
	for _, network := range o.Networks {
		paths = append(paths, network.Tap, network.Socket)
	}
	for _, share := range o.Shares {
		paths = append(paths, share.Path)
	}
	for _, device := range o.VhostUser {
		paths = append(paths, device.Socket)
	}
	for _, device := range o.Pmem {
		paths = append(paths, device.Path)
	}
	if o.Vsock != nil {
		paths = append(paths, o.Vsock.Socket)
		paths = slices.AppendSeq(paths, maps.Values(o.Vsock.HostPorts))
	}
	return paths
}
