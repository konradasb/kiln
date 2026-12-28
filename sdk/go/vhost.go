package kiln

import "os"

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
