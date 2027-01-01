package diskserver

import "github.com/konradasb/kiln/sdk/go/internal/fetchqueue"

// maxErrors is the number of unsent reports from which on a failure has no
// message. A VM that does not read its reports would otherwise fill the memory of
// the server with messages.
const maxErrors = 1024

// client is a VM that uses an image. The lock of the image protects its state.
type client struct {
	// waiting contains whether the guest waits for each piece.
	waiting []bool
	// wanted contains the pieces that the guest waits for, oldest first. Some can
	// be obsolete.
	wanted fetchqueue.UniqueRuns
	// news contains the reports that were not sent yet.
	news []news
	// wake receives a value after an addition to news, and after a failure.
	wake chan struct{}
}

// news is a report about consecutive pieces.
type news struct {
	first, count int
	// failure is the error of a piece that cannot be fetched. It is empty for
	// pieces that are ready.
	failure string
}

// newClient returns a client of an image with this number of pieces.
func newClient(pieces int) *client {
	return &client{
		waiting: make([]bool, pieces),
		wanted:  fetchqueue.NewUniqueRuns(pieces),
		wake:    make(chan struct{}, 1),
	}
}

// want requests a piece that the guest waits for.
func (c *client) want(index int) {
	c.waiting[index] = true
	c.wanted.Add(index)
}

// nextWanted removes the next piece that the guest waits for from the requests.
func (c *client) nextWanted() (int, bool) {
	for {
		index, found := c.wanted.Take()
		if !found || c.waiting[index] {
			return index, found
		}
	}
}

// tell adds a report. Adjacent ranges with the same result become one report.
func (c *client) tell(report news) {
	if report.failure != "" && len(c.news) >= maxErrors {
		report.failure = "the piece cannot be fetched"
	}
	if last := len(c.news) - 1; last >= 0 && report.failure == c.news[last].failure &&
		c.news[last].first+c.news[last].count == report.first {
		c.news[last].count += report.count
	} else {
		c.news = append(c.news, report)
	}
	c.interrupt()
}

// interrupt wakes the connection of the client, which then checks the image.
func (c *client) interrupt() {
	select {
	case c.wake <- struct{}{}:
	default:
	}
}
