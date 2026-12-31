//go:build !linux

package kiln

// directFlag has no effect, because Kiln supports direct I/O only on Linux.
const directFlag = 0
