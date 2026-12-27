package kiln

import (
	"fmt"
	"math/bits"
	"strconv"
	"strings"
)

// ByteSize is a size in bytes. The API represents it as a string with a unit,
// such as "512MiB".
type ByteSize uint64

// The units of a ByteSize.
const (
	KiB ByteSize = 1 << (10 * (iota + 1))
	MiB
	GiB
	TiB
)

// byteUnits contains all units, starting with the largest.
var byteUnits = []struct {
	name string
	size ByteSize
}{{"TiB", TiB}, {"GiB", GiB}, {"MiB", MiB}, {"KiB", KiB}, {"B", 1}}

// String returns the size in the largest unit that divides it.
func (s ByteSize) String() string {
	for _, unit := range byteUnits {
		if s >= unit.size && s%unit.size == 0 {
			return strconv.FormatUint(uint64(s/unit.size), 10) + unit.name
		}
	}
	return "0B"
}

// MarshalText returns the same text as String.
func (s ByteSize) MarshalText() ([]byte, error) {
	return []byte(s.String()), nil
}

// UnmarshalText parses a number with a unit: B, KiB, MiB, GiB or TiB.
func (s *ByteSize) UnmarshalText(text []byte) error {
	for _, unit := range byteUnits {
		digits, found := strings.CutSuffix(string(text), unit.name)
		if !found {
			continue
		}
		number, err := strconv.ParseUint(strings.TrimSuffix(digits, " "), 10, 64)
		if err != nil {
			break
		}
		high, low := bits.Mul64(number, uint64(unit.size))
		if high != 0 {
			return fmt.Errorf("kiln: %q is too large", text)
		}
		*s = ByteSize(low)
		return nil
	}
	return fmt.Errorf("kiln: %q is not a size such as 512MiB", text)
}
