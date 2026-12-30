package kiln

import (
	"context"
	"fmt"
	"os"
	"slices"
	"strconv"
	"strings"
)

// vhostNet is the device file of the driver vhost-net.
const vhostNet = "/dev/vhost-net"

// vhost opens the files with which the host kernel serves a network card, one
// for each queue pair. There are none if the card does not have [Network.Vhost].
func (r *resources) vhost(card Network) ([]*os.File, error) {
	if !card.Vhost {
		return nil, nil
	}
	files, err := openRepeatedly(vhostNet, max(card.Queues, 1))
	r.opened = append(r.opened, files...)
	return files, err
}

// openRepeatedly opens a file for reading and writing this many times. No file
// stays open after an error. The number can come from the process of a VM, and
// must not use up the files of this program.
func openRepeatedly(path string, count int) ([]*os.File, error) {
	if count > maxPassedFiles {
		return nil, fmt.Errorf("%d queue pairs have more files than a request", count)
	}
	files := make([]*os.File, 0, count)
	for range count {
		file, err := os.OpenFile(path, os.O_RDWR, 0)
		if err != nil {
			for _, opened := range files {
				opened.Close()
			}
			return nil, err
		}
		files = append(files, file)
	}
	return files, nil
}

// omitUnacceptedVhost clears [Network.Vhost] in the spec of a parent if its
// process is from Kiln 1.0, which refuses the files. Kiln then serves the cards
// of the children itself.
func (c *Client) omitUnacceptedVhost(ctx context.Context, parent *Spec) error {
	hasVhost := func(card Network) bool { return card.Vhost }
	if !slices.ContainsFunc(parent.Networks, hasVhost) {
		return nil
	}
	version, err := c.Version(ctx)
	if err != nil {
		return err
	}
	if !version.acceptsVhostFiles() {
		for index := range parent.Networks {
			parent.Networks[index].Vhost = false
		}
	}
	return nil
}

// acceptsVhostFiles returns whether the process accepts files of vhost-net, which
// are new in version 1.4 of the API.
func (v *Version) acceptsVhostFiles() bool {
	minor, isFirst := strings.CutPrefix(v.API, "1.")
	number, err := strconv.Atoi(minor)
	return isFirst && err == nil && number >= 4
}
