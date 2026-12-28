package memoryserver

import (
	"strings"
	"testing"
)

func FuzzMessages(f *testing.F) {
	f.Add(`{"want":{"position":0,"size":8192}}`+"\n"+`{"taken":{"id":1}}`, true)
	f.Add(`{"soon":{"ranges":[{"position":0,"size":12288},{"position":4096,"size":4096}]}}`, true)
	f.Add(`{"want":{"position":-4096,"size":9223372036854775807}}`, true)
	f.Add(`{"soon":null}`+"\n"+`{"complete":{}}`, true)
	f.Add(`{"hello":{"versions":[1],"memory_bytes":-4096,"window":1}}`, false)
	f.Fuzz(func(t *testing.T, packets string, greets bool) {
		kiln := connect(t, t.Context(), serving(numbered(3)))
		if greets {
			kiln.Say(`{"hello":{"versions":[1],"memory_bytes":12288,"window":64}}`)
		}
		// The connection of the test holds 100 packets.
		for _, packet := range strings.SplitN(packets, "\n", 90) {
			kiln.Say("%s", packet)
		}
		kiln.Disconnect()
		// The result depends on the messages.
		_ = kiln.End()
	})
}
