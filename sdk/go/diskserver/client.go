package diskserver

import "context"

// client is a VM that uses an image. The lock of the image protects its state.
type client struct {
	// attached is closed after image has been set.
	attached chan struct{}
	image    *Image
	// waiting contains the pieces that the guest waits for.
	waiting map[int]struct{}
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

// newClient returns a client that is not attached to an image.
func newClient() *client {
	return &client{
		attached: make(chan struct{}),
		waiting:  make(map[int]struct{}),
		wake:     make(chan struct{}, 1),
	}
}

// want requests a range that the guest waits for.
func (c *client) want(ctx context.Context, part part) error {
	select {
	case <-c.attached:
		return c.image.want(c, part)
	case <-ctx.Done():
		return context.Cause(ctx)
	}
}

// tell adds a report. Adjacent ranges of ready pieces become one report.
func (c *client) tell(report news) {
	if last := len(c.news) - 1; last >= 0 && report.failure == "" && c.news[last].failure == "" &&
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
