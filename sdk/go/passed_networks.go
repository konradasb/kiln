package kiln

import (
	"errors"
	"fmt"
)

// NetworkOption is the type of [WithNetwork], which applies to a new and to a
// restored VM.
type NetworkOption struct {
	id      string
	network ChildNetwork
}

func (o NetworkOption) applyToCreate(request *createVM) {
	if request.networks == nil {
		request.networks = make(map[string]ChildNetwork)
	}
	request.networks[o.id] = o.network
}

func (o NetworkOption) applyToRestore(request *createVM) { o.applyToCreate(request) }

// WithNetwork connects the network card with this ID, which must have the
// backend [NetworkAutomatic], to a network that [CreateNetworks] has created. A
// Kiln process in a jail cannot create such a network itself:
//
//	card := kiln.Network{ID: "net0", Backend: kiln.NetworkAutomatic}
//	networks, err := kiln.CreateNetworks(ctx, exec.Command("kiln"), card, 1)
//	if err != nil {
//		return err
//	}
//	defer networks[0].Close()
//	spec.Networks = []kiln.Network{card}
//	vm, err := client.Run(ctx, spec, kiln.WithNetwork(card.ID, networks[0]))
//
// The VM has its own copies of the files, so close the network afterwards.
func WithNetwork(id string, network ChildNetwork) NetworkOption {
	return NetworkOption{id: id, network: network}
}

// numberNetworks adds the networks of the caller to the document. It returns
// their files, which are sent after those of descriptors.
//
// Kiln expects the files in ascending order of the numbers in the request, which
// have no other meaning. So the files of the networks have the numbers after the
// highest descriptor.
func (r *createVM) numberNetworks(descriptors []int) (passedFiles, error) {
	first := 0
	if len(descriptors) > 0 {
		first = descriptors[len(descriptors)-1] + 1
	}
	var files passedFiles
	for id, network := range r.networks {
		if network.Device == nil || network.Rules == nil {
			err := errors.New("not a network of CreateNetworks with the backend automatic")
			return nil, fmt.Errorf("kiln: network card %s: %w", id, err)
		}
		if r.Networks == nil {
			r.Networks = make(map[string]newNetwork)
		}
		r.Networks[id] = files.addNetwork(network, first)
	}
	return files, nil
}

// addNetwork adds the files of a network with an open device, and returns the
// reference to it. The number of a file is its position, plus first.
func (f *passedFiles) addNetwork(network ChildNetwork, first int) newNetwork {
	sent := newNetwork{
		Device:  f.add(network.Device),
		MTU:     network.MTU,
		Tap:     network.Tap,
		Address: network.Address,
		Rules:   f.addOptional(network.Rules),
		Ports:   network.Ports,
	}
	sent.Device.Position += first
	if sent.Rules != nil {
		sent.Rules.Position += first
	}
	for _, queue := range network.OtherQueues {
		passed := f.add(queue)
		passed.Position += first
		sent.OtherQueues = append(sent.OtherQueues, passed)
	}
	for _, connection := range network.Vhost {
		passed := f.add(connection)
		passed.Position += first
		sent.Vhost = append(sent.Vhost, passed)
	}
	return sent
}
