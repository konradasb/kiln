package kiln

import "syscall"

// otherSignals contains the numbers in Linux of all signals with another number
// on this host. Linux does not have those with zero.
var otherSignals = map[syscall.Signal]int{
	syscall.SIGEMT:  0,
	syscall.SIGBUS:  7,
	syscall.SIGSYS:  31,
	syscall.SIGURG:  23,
	syscall.SIGSTOP: 19,
	syscall.SIGTSTP: 20,
	syscall.SIGCONT: 18,
	syscall.SIGCHLD: 17,
	syscall.SIGIO:   29,
	syscall.SIGINFO: 0,
	syscall.SIGUSR1: 10,
	syscall.SIGUSR2: 12,
}
