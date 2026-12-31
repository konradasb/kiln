package kiln

import (
	"fmt"
	"syscall"
)

// lastSignal is the last signal that the guest agent can send. The real-time
// signals follow it.
const lastSignal = 31

// linuxSignal returns the number of a signal of this host in a Linux guest.
func linuxSignal(signal syscall.Signal) (int, error) {
	number := int(signal)
	if other, ok := otherSignals[signal]; ok {
		number = other
	}
	if number < 1 || number > lastSignal {
		return 0, fmt.Errorf("kiln: the guest agent cannot send signal %d (%v)", int(signal), signal)
	}
	return number, nil
}
