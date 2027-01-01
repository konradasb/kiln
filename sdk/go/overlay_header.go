package kiln

import (
	"bytes"
	"encoding/binary"
	"errors"
	"fmt"
	"io"
	"os"
	"syscall"
)

const (
	// overlayHeaderSize is the size of the header of an overlay.
	overlayHeaderSize = 4096

	// maxOverlayState is the highest number of a state in the header.
	maxOverlayState = 3
)

// overlaySignature is at the start of each overlay.
var overlaySignature = []byte("KILN-OVL")

// checkOverlay fails unless a file is an overlay of Kiln. The path comes from the
// process of the VM, and decides where this program creates a file to which that
// process can write.
func checkOverlay(path string) error {
	if err := readOverlayHeader(path); err != nil {
		return fmt.Errorf("%w; specify the location of the new overlay", err)
	}
	return nil
}

// readOverlayHeader reads and checks the header of an overlay.
func readOverlayHeader(path string) error {
	// Opening another kind of file can block or have an effect on a device.
	status, err := os.Stat(path)
	if err != nil {
		return err
	}
	if !status.Mode().IsRegular() {
		return fmt.Errorf("%s is not a regular file", path)
	}
	file, err := os.OpenFile(path, os.O_RDONLY|syscall.O_NONBLOCK, 0)
	if err != nil {
		return err
	}
	defer file.Close()
	header := make([]byte, overlayHeaderSize)
	_, err = io.ReadFull(file, header)
	if err != nil && !errors.Is(err, io.EOF) && !errors.Is(err, io.ErrUnexpectedEOF) {
		return err
	}
	if err != nil || !isOverlayHeader(header) {
		return fmt.Errorf("%s is not an overlay of a known version", path)
	}
	return nil
}

// isOverlayHeader returns whether these bytes are the header of an overlay. The
// document docs/overlay-format.md describes the fields.
func isOverlayHeader(header []byte) bool {
	// In version 1, the fields from offset 56 on are reserved.
	reserved := map[uint32]int{1: 56, 2: 72}[binary.LittleEndian.Uint32(header[8:])]
	return bytes.HasPrefix(header, overlaySignature) && reserved != 0 &&
		binary.LittleEndian.Uint32(header[12:]) <= maxOverlayState &&
		len(bytes.Trim(header[reserved:], "\x00")) == 0
}
