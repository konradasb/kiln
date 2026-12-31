//go:build !darwin

package kiln

import "syscall"

// otherSignals is empty, because this host has the numbers of Linux.
var otherSignals map[syscall.Signal]int
