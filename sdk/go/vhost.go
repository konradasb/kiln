package kiln

import (
	"context"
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
	var files []*os.File
	for range max(card.Queues, 1) {
		file, err := os.OpenFile(vhostNet, os.O_RDWR, 0)
		if err != nil {
			return nil, err
		}
		r.opened = append(r.opened, file)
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
