//go:build !linux || arm

package diskserver

import "os"

// checkWriteBack does nothing. Kiln supports disk servers only on 64-bit Linux,
// so this function serves only tests of programs that use the SDK.
func checkWriteBack(*os.File) error {
	return nil
}
