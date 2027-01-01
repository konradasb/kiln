//! The connection of a network device to the host.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, RawFd};
use std::sync::Arc;

use kiln_memory::IoBuffers;
use kiln_tap::Tap;
use kiln_units::ByteSize;

use crate::frame_stream::{FrameStream, StreamAccess};
use crate::offloads;

/// The host side of a network device.
#[derive(Debug)]
pub enum Link {
    /// A tap device. The kernel handles checksums and segmentation offloads.
    Tap(Tap),
    /// A stream socket to a userspace network stack such as passt. It has no offloads.
    Stream(FrameStream),
}

impl Link {
    /// Returns the MTU of the network, in bytes.
    #[must_use]
    pub fn mtu(&self) -> u16 {
        match self {
            Self::Tap(tap) => tap.mtu(),
            Self::Stream(_) => FrameStream::MTU,
        }
    }

    /// Returns the virtio features for the offloads that the link supports.
    pub(crate) fn offload_features(&self) -> u64 {
        match self {
            Self::Tap(tap) => offloads::features(tap.has_udp_segmentation()),
            Self::Stream(_) => 0,
        }
    }

    /// Configures the link for a driver that accepted these virtio features.
    pub(crate) fn accept_features(&self, features: u64) -> io::Result<()> {
        match self {
            Self::Tap(tap) => tap.set_offloads(offloads::for_tap(features)),
            Self::Stream(_) => Ok(()),
        }
    }

    /// Returns the number of queues, which is at least one.
    #[must_use]
    pub fn queue_count(&self) -> usize {
        match self {
            Self::Tap(tap) => tap.queue_count(),
            Self::Stream(_) => 1,
        }
    }

    /// Returns the files of all queues.
    pub fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        let (tap, stream) = match self {
            Self::Tap(tap) => (Some(tap), None),
            Self::Stream(stream) => (None, Some(stream)),
        };
        let of_tap = tap.into_iter().flat_map(Tap::files);
        of_tap.chain(stream.map(AsFd::as_fd))
    }

    /// Selects the number of queues among which the host distributes the frames for the guest.
    ///
    /// # Errors
    ///
    /// Fails if the link has fewer queues, or if the host refuses the change.
    pub(crate) fn activate_queues(&self, count: usize) -> io::Result<()> {
        match self {
            Self::Tap(tap) => tap.activate_queues(count),
            Self::Stream(_) if count == 1 => Ok(()),
            Self::Stream(_) => Err(io::ErrorKind::InvalidInput.into()),
        }
    }
}

impl From<Tap> for Link {
    fn from(tap: Tap) -> Self {
        Self::Tap(tap)
    }
}

impl From<FrameStream> for Link {
    fn from(stream: FrameStream) -> Self {
        Self::Stream(stream)
    }
}

/// A queue of a link, which one task serves.
#[derive(Clone, Debug)]
pub(crate) struct LinkQueue {
    /// The link.
    link: Arc<Link>,
    /// The index of the queue.
    index: usize,
}

impl LinkQueue {
    /// Returns the queue with this index, which must be less than [`Link::queue_count`].
    pub(crate) fn new(link: Arc<Link>, index: usize) -> Self {
        Self { link, index }
    }

    /// Returns the link.
    pub(crate) fn link(&self) -> &Link {
        &self.link
    }

    /// Returns the index of the queue.
    pub(crate) fn index(&self) -> usize {
        self.index
    }

    /// Returns the file of the queue.
    pub(crate) fn file(&self) -> BorrowedFd<'_> {
        match &*self.link {
            Link::Tap(tap) => tap.queue(self.index),
            Link::Stream(stream) => stream.as_fd(),
        }
    }

    /// Returns access to the queue for moving frames. Only one thread can have access to a stream
    /// at a time.
    pub(crate) fn access(&self) -> LinkAccess<'_> {
        match &*self.link {
            Link::Tap(tap) => LinkAccess::Packets(tap.queue(self.index), Some(tap)),
            Link::Stream(stream) => LinkAccess::Stream(stream.access()),
        }
    }
}

impl AsRawFd for LinkQueue {
    fn as_raw_fd(&self) -> RawFd {
        self.file().as_raw_fd()
    }
}

/// Access to a link for moving frames. Every frame has the virtio header in front.
#[derive(Debug)]
pub(crate) enum LinkAccess<'link> {
    /// Each system call moves one frame, including its virtio header. The tap device reports
    /// failures. Tests use a socket without one.
    Packets(BorrowedFd<'link>, Option<&'link Tap>),
    /// Frames are parts of a byte stream.
    Stream(StreamAccess<'link>),
}

impl LinkAccess<'_> {
    /// Returns whether a frame can be sent now. If not, the link becomes writable later.
    pub(crate) fn can_send(&mut self) -> bool {
        match self {
            Self::Packets(..) => true,
            Self::Stream(stream) => stream.flush(),
        }
    }

    /// Returns whether frames are parts of a byte stream. The first bytes of a frame to send must
    /// then be a copy, because the length prefix replaces the virtio header.
    pub(crate) fn is_stream(&self) -> bool {
        matches!(self, Self::Stream(_))
    }

    /// Receives a frame into the first `count` buffers, and the part that does not fit into
    /// `overflow`. A stream uses all buffers. Returns the size of the whole frame.
    ///
    /// # Errors
    ///
    /// Fails with [`io::ErrorKind::WouldBlock`] if there is no frame.
    pub(crate) fn receive(
        &mut self,
        buffers: &mut IoBuffers,
        count: usize,
        overflow: &mut [u8],
    ) -> io::Result<ByteSize> {
        match self {
            Self::Packets(file, tap) => {
                let received = buffers.read_into_first(count, *file, overflow);
                received.inspect_err(|error| report_failure(*tap, error))
            }
            Self::Stream(stream) => {
                let frame = stream.next_frame()?;
                buffers.fill_from(frame, overflow).map_err(io::Error::other)
            }
        }
    }

    /// Sends a frame that consists of `start` followed by the content of `rest`. A stream
    /// overwrites the virtio header in `start`.
    ///
    /// # Errors
    ///
    /// Fails if the frame is dropped.
    pub(crate) fn send(&mut self, start: &mut [u8], rest: &mut IoBuffers) -> io::Result<()> {
        match self {
            Self::Packets(file, tap) => {
                let sent = send_packet(start, rest, *file);
                sent.inspect_err(|error| report_failure(*tap, error))
            }
            Self::Stream(stream) => stream.send(start, rest),
        }
    }
}

/// Has the tap device report an error.
fn report_failure(tap: Option<&Tap>, error: &io::Error) {
    if let Some(tap) = tap {
        tap.report_failure(error);
    }
}

/// Sends a frame with one system call.
fn send_packet(start: &[u8], rest: &mut IoBuffers, file: BorrowedFd<'_>) -> io::Result<()> {
    loop {
        match rest.write_after(start, file) {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            sent => return sent.map(drop),
        }
    }
}
