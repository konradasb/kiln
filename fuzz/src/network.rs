//! The network device.

use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::os::unix::net::{UnixDatagram, UnixStream};
use std::sync::Arc;

use arbitrary::{Arbitrary, Unstructured};
use kiln_event_loop::Worker;
use kiln_net::{DhcpScope, FrameStream, Link, Network, NetworkLimits, NetworkSettings, Tap};
use kiln_packet_filter::{PacketFilter, Surroundings};
use kiln_units::MacAddress;

use crate::device_session::{self, HostSide, Request, any_request};
use crate::dhcp::{LEASE, Sent};
use crate::reached::reached;

/// The number of queue pairs of a tap device with several.
const PAIRS: usize = 3;

/// The size of the header before each frame of the guest.
const VIRTIO_HEADER_SIZE: usize = 12;

/// The maximum number of an action that announces the actual length of its frame. Each further one
/// announces one more byte.
const MAX_COMPLETE: u32 = 0xc0;

/// The host side of a network with a tap device, with a socket for each queue.
struct FarEnds(Vec<UnixDatagram>);

impl HostSide<Network> for FarEnds {
    /// Sends a frame, whose declared length can far exceed its content.
    fn act(&mut self, _device: &Network, action: u8, content: &[u8]) {
        // A tap device adds a virtio header to each frame.
        let mut frame = vec![0; 12];
        frame.extend(content);
        frame.resize(frame.len() + usize::from(action) * 256, action);
        // The host can still have frames in the queues that the driver no longer uses.
        let socket = &self.0[usize::from(action) % self.0.len()];
        // The frame is dropped if there is no room, as on any network.
        let _ = socket.send(&frame);
    }

    fn take(&mut self) {
        for socket in &self.0 {
            while socket.recv(&mut [0]).is_ok() {
                reached("a frame to a tap device");
            }
        }
    }
}

/// The peer of a stream network, in place of passt.
struct FarStream(UnixStream);

impl HostSide<Network> for FarStream {
    /// Sends a complete frame in most cases, a part of a frame, or one with an invalid length.
    fn act(&mut self, _device: &Network, action: u8, content: &[u8]) {
        let excess = u32::from(action).saturating_sub(MAX_COMPLETE);
        let prefix = (u32::try_from(content.len()).unwrap() + excess).to_be_bytes();
        // Most writes begin with the length of a frame. The others continue the previous frame.
        let skipped = if action.is_multiple_of(16) {
            prefix.len()
        } else {
            0
        };
        let _ = self.0.write(&prefix[skipped..]);
        let _ = self.0.write(content);
    }

    fn take(&mut self) {
        while self.0.read(&mut [0; 4096]).is_ok_and(|count| count > 0) {
            reached("a frame to a stream");
        }
    }
}

/// Runs arbitrary driver actions on a network device, while frames arrive.
pub fn network(data: &[u8]) {
    let input = &mut Unstructured::new(data);
    if input.arbitrary().unwrap_or(false) {
        let (near, far) = UnixStream::pair().unwrap();
        far.set_nonblocking(true).unwrap();
        let link = FrameStream::new(near).unwrap().into();
        run(link, &mut FarStream(far), input);
    } else {
        let pair_count = if input.arbitrary().unwrap_or(false) {
            PAIRS
        } else {
            1
        };
        let sockets = (0..pair_count).map(|_| UnixDatagram::pair().unwrap());
        let (mut near, far): (Vec<_>, Vec<_>) = sockets.unzip();
        for socket in near.iter().chain(&far) {
            socket.set_nonblocking(true).unwrap();
        }
        let first = near.remove(0);
        run(
            Tap::from_sockets(first, near).into(),
            &mut FarEnds(far),
            input,
        );
    }
}

/// The maximum size of a frame without segmentation: the MTU and the Ethernet header.
const MAX_FRAME_SIZE: usize = 1514;

/// Creates a frame, a command that selects a number of queue pairs, a DHCP request, or a request of
/// arbitrary bytes, which is usually shorter than a header.
fn frame_or_command(bytes: &mut Unstructured<'_>) -> arbitrary::Result<Request> {
    if bytes.ratio(1, 8)? {
        let count = bytes.int_in_range(0..=PAIRS + 1)?;
        let count = u8::try_from(count).unwrap();
        return Ok(Request {
            content: vec![4, 0, count, 0],
            room: 1,
        });
    }
    if bytes.ratio(1, 8)? {
        let frame = Sent::arbitrary(bytes)?.bytes();
        return Ok(Request {
            content: [vec![0; VIRTIO_HEADER_SIZE], frame].concat(),
            room: 0,
        });
    }
    if bytes.ratio(3, 4)? {
        let size = bytes.int_in_range(0..=MAX_FRAME_SIZE)?;
        // Most headers request no offload.
        let mut content = if bytes.ratio(1, 4)? {
            bytes.arbitrary::<[u8; VIRTIO_HEADER_SIZE]>()?.to_vec()
        } else {
            vec![0; VIRTIO_HEADER_SIZE]
        };
        let start = bytes.len().min(size).min(32);
        content.extend(bytes.bytes(start)?);
        content.resize(VIRTIO_HEADER_SIZE + size, 0);
        return Ok(Request { content, room: 0 });
    }
    any_request(bytes)
}

/// Runs a driver of a network device with this link.
fn run(link: Link, far: &mut impl HostSide<Network>, input: &mut Unstructured<'_>) {
    let worker = Arc::new(Worker::stepped().unwrap());
    let settings = NetworkSettings {
        mac_address: MacAddress::new([2, 0, 0, 0, 0, 1]).unwrap(),
        mtu: Some(1500),
    };
    let workers = (0..link.queue_count()).map(|_| Arc::clone(&worker));
    let mut device = Network::new(workers.collect(), link, settings, NetworkLimits::default());
    if input.arbitrary().unwrap_or(false) {
        let surroundings = Surroundings {
            host: Ipv4Addr::new(198, 18, 0, 6),
            name_server: Ipv4Addr::new(198, 18, 0, 1),
        };
        let reach = ["udp:10.0.0.0/8:53", "a.example"].map(|rule| rule.parse().unwrap());
        device = device.with_filter(PacketFilter::new(surroundings, reach.into()));
    }
    if input.arbitrary().unwrap_or(false) {
        device = device.with_metadata(Arc::default());
    }
    if input.arbitrary().unwrap_or(false) {
        let is_filtered = input.arbitrary().unwrap_or(false);
        let scope = if is_filtered {
            DhcpScope::Filtered
        } else {
            DhcpScope::Always
        };
        device = device.with_lease(LEASE, scope);
    }
    device_session::run(device, &worker, far, frame_or_command, input);
}
