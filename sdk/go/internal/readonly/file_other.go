//go:build !linux

package readonly

import "os"

// reopen uses the path of the file. Kiln supports memory and disk servers only on
// Linux, so this function serves only tests of programs that use the SDK.
func reopen(file *os.File) (*os.File, error) {
	return os.Open(file.Name())
}

// IsWritable returns whether the descriptor of a file allows writing. It is
// implemented only on Linux.
func IsWritable(*os.File) (bool, error) {
	return false, nil
}
