package kiln

import "syscall"

// directFlag makes the open files of a disk bypass the page cache of the host.
const directFlag = syscall.O_DIRECT
