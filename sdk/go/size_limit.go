package kiln

import (
	"fmt"
	"math"
)

// unlimited is a size that no guest can exceed.
const unlimited ByteSize = math.MaxUint64

// sizeLimit limits the data that the host accepts from a guest.
type sizeLimit struct {
	maximum, remaining ByteSize
}

// newSizeLimit returns a limit of which nothing is used.
func newSizeLimit(maximum ByteSize) sizeLimit {
	return sizeLimit{maximum: maximum, remaining: maximum}
}

// take returns how much of the next data is within the limit, and subtracts it.
func (l *sizeLimit) take(size ByteSize) ByteSize {
	taken := min(size, l.remaining)
	l.remaining -= taken
	return taken
}

// exceeded returns the error for more data than the limit of an operation.
func (l *sizeLimit) exceeded(operation string) error {
	return fmt.Errorf("kiln: the guest sent more than the maximum of %v for %s [%w]",
		l.maximum, operation, ErrGuestDataTooLarge)
}
