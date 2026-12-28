package diskserver

// maxErrors is the number of unsent reports from which on a failure has no
// message. A VM that does not read its reports would otherwise fill the memory of
// the server with messages.
const maxErrors = 1024

// client is a VM that uses an image. The lock of the image protects its state.
type client struct {
	// waiting contains whether the guest waits for each piece.
	waiting []bool
	// news contains the reports that were not sent yet.
	news []news
	// wake receives a value after an addition to news.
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
	return &client{waiting: make([]bool, pieces), wake: make(chan struct{}, 1)}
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
	select {
	case c.wake <- struct{}{}:
	default:
	}
}
