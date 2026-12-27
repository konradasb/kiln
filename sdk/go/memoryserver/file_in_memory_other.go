//go:build !linux

package memoryserver

import "os"

// fileInMemory creates an unnamed file with this content. Kiln runs only on
// Linux, so this function serves only tests of programs that use this package.
func fileInMemory(data []byte) (*os.File, error) {
	file, err := os.CreateTemp("", "kiln-memory-")
	if err != nil {
		return nil, err
	}
	if err := os.Remove(file.Name()); err != nil {
		file.Close()
		return nil, err
	}
	if _, err := file.Write(data); err != nil {
		file.Close()
		return nil, err
	}
	return file, nil
}
