//! virtio-net device.
//!
//! The device transfers Ethernet frames between the guest and a [`Link`]: a tap device, or a stream
//! socket to a userspace network stack. With a tap device, the guest and the host agree on
//! offloads. Packets of up to 64 KiB then cross the device unsegmented and without a checksum. A
//! packet that does not leave the host needs neither segmentation nor a checksum at all.
#![forbid(unsafe_code)]
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![cfg_attr(not(test), warn(clippy::arithmetic_side_effects))]

mod activity;
mod announcement;
mod frame_stream;
mod kernel_service;
mod link;
mod offered_lease;
mod offloads;
mod queue_pairs;
mod receiver;
mod task;
mod transmitter;

#[cfg(test)]
#[cfg(target_os = "linux")]
mod test_queue;
#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests;

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use activity::NetworkCounters;
use announcement::Announcer;
use kernel_service::KernelService;
use kiln_dhcp::Lease;
use kiln_event_loop::Worker;
use kiln_metadata::MetadataService;
use kiln_packet_filter::PacketFilter;
use kiln_rate_limit::RateLimits;
use kiln_units::ByteSize;
use kiln_vhost::VhostNet;
use kiln_virtio::{Device, DeviceKind, Session, SessionRunner, read_registers};
use serde_json::Value;
use zerocopy::{Immutable, IntoBytes};

pub use activity::{FrameActivity, NetworkActivity};
pub use frame_stream::FrameStream;
pub use kiln_tap::{Tap, TapError};
pub use kiln_units::MacAddress;
pub use link::Link;
use link::LinkQueue;
pub use offered_lease::DhcpScope;
use offered_lease::OfferedLease;
use queue_pairs::QueuePairs;
use task::{NetworkTask, PairParts};

/// The size of each queue, in descriptors.
const QUEUE_SIZE: u16 = 256;

/// The size of the virtio header in front of each frame. The header says which checksum and
/// segmentation work remains to be done.
const HEADER_SIZE: ByteSize = ByteSize::from_bytes(12);

/// `VIRTIO_NET_F_MTU`: the device reports the MTU.
const FEATURE_MTU: u64 = 1 << 3;

/// `VIRTIO_NET_F_MAC`: the device reports a MAC address.
const FEATURE_MAC_ADDRESS: u64 = 1 << 5;

/// `VIRTIO_NET_F_MRG_RXBUF`: a received frame can span several descriptor chains.
const FEATURE_MERGEABLE_BUFFERS: u64 = 1 << 15;

/// The network settings that the guest reads from the device.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NetworkSettings {
    /// The MAC address of the device.
    pub mac_address: MacAddress,
    /// The MTU in bytes. Without a value, the guest assumes 1500.
    pub mtu: Option<u16>,
}

/// A virtio-net device.
#[derive(Debug)]
pub struct Network {
    /// Runs a task for each queue pair.
    runner: SessionRunner,
    /// The host side of the device.
    link: Arc<Link>,
    /// The queue pairs.
    pairs: Arc<QueuePairs>,
    /// The size of each queue.
    queue_sizes: Vec<u16>,
    /// The settings that the guest reads.
    settings: NetworkSettings,
    /// The rate limits of both directions.
    limits: NetworkLimits,
    /// The egress filter. Without a filter, the guest can send any frame.
    filter: Option<Arc<PacketFilter>>,
    /// The metadata service, if it is enabled. The service outlives a session, because the guest
    /// keeps its connections and tokens when the VM is paused for a snapshot.
    metadata: Option<Arc<Mutex<MetadataService>>>,
    /// The configuration that the guest can request by DHCP.
    lease: Option<OfferedLease>,
    /// The traffic counters of each queue pair.
    counters: Vec<Arc<NetworkCounters>>,
    /// The kernel service for each queue pair, or none if Kiln always serves them.
    kernel: Vec<Arc<KernelService>>,
    /// Whether the MAC address must be announced, and the task has not begun to do so.
    must_announce: Arc<AtomicBool>,
}

/// The rate limits of a network device. The size of a frame does not include the virtio header. An
/// unsegmented packet counts as one frame, even if the host segments it later.
#[derive(Clone, Debug, Default)]
pub struct NetworkLimits {
    /// The limits for frames to the guest.
    pub receive: RateLimits,
    /// The limits for frames from the guest.
    pub send: RateLimits,
}

/// The configuration registers of the device (`struct virtio_net_config`), up to the last one that
/// Kiln uses.
#[derive(Clone, Copy, Debug, Immutable, IntoBytes)]
#[repr(C)]
struct NetworkConfiguration {
    /// The MAC address.
    mac_address: [u8; 6],
    /// The link status. Drivers ignore this register, because `VIRTIO_NET_F_STATUS` is not offered.
    status: u16,
    /// The number of queue pairs. The register is zero if the device has only one pair, and does
    /// not offer `VIRTIO_NET_F_MQ`.
    max_queue_pairs: u16,
    /// The MTU in bytes.
    mtu: u16,
}

impl Network {
    /// Returns the host side of the device, which is closed after the drop of all references.
    #[must_use]
    pub fn link(&self) -> Arc<Link> {
        Arc::clone(&self.link)
    }

    /// Returns a device that is connected to `link`, with a queue pair for each queue of the link.
    /// The worker with the same index serves the pair. Pairs can share workers. A pair without a
    /// worker is not served.
    #[must_use]
    pub fn new(
        workers: Vec<Arc<Worker>>,
        link: Link,
        settings: NetworkSettings,
        limits: NetworkLimits,
    ) -> Self {
        let link = Arc::new(link);
        let pairs = QueuePairs::new(Arc::clone(&link));
        Self {
            runner: SessionRunner::with_workers(workers),
            queue_sizes: vec![QUEUE_SIZE; pairs.queue_count()],
            counters: (0..pairs.count()).map(|_| Arc::default()).collect(),
            pairs: Arc::new(pairs),
            link,
            settings,
            limits,
            filter: None,
            metadata: None,
            lease: None,
            kernel: Vec::new(),
            must_announce: Arc::default(),
        }
    }

    /// Adds an egress filter. The guest can then send only the frames that the filter permits.
    #[must_use]
    pub fn with_filter(self, filter: PacketFilter) -> Self {
        Self {
            filter: Some(Arc::new(filter)),
            ..self
        }
    }

    /// Enables the metadata service, which serves this document to the guest over HTTP. Frames for
    /// the service never reach the network, so the egress filter does not apply to them.
    #[must_use]
    pub fn with_metadata(self, metadata: Arc<Value>) -> Self {
        Self {
            metadata: Some(Arc::new(Mutex::new(MetadataService::new(metadata)))),
            ..self
        }
    }

    /// Answers the DHCP requests of the guest with this configuration, in this scope. Other frames
    /// are not changed.
    #[must_use]
    pub fn with_lease(self, lease: Lease, scope: DhcpScope) -> Self {
        Self {
            lease: Some(OfferedLease { lease, scope }),
            ..self
        }
    }

    /// Lets the host kernel serve the queue pairs, each with one of these connections to vhost-net.
    /// The kernel applies neither rate limits nor the egress filter, and does not count frames. The
    /// device must have a tap device, and neither limits, a filter, the metadata service nor a DHCP
    /// lease.
    ///
    /// Kiln serves the pairs itself while the memory of a restored guest is incomplete, and between
    /// [`Self::suspend_vhost`] and [`Self::resume_vhost`].
    ///
    /// # Errors
    ///
    /// Fails if the host cannot create an event.
    pub fn with_vhost(self, connections: Vec<VhostNet>) -> io::Result<Self> {
        let services = connections.into_iter().map(KernelService::new);
        Ok(Self {
            kernel: services
                .map(|service| service.map(Arc::new))
                .collect::<Result<_, _>>()?,
            ..self
        })
    }

    /// Stops the service of the host kernel, so that every later write to guest memory is recorded
    /// ([`GuestMemory::track_written_pages`](kiln_memory::GuestMemory::track_written_pages)). The
    /// kernel does not access the memory after this call, and Kiln continues to serve the driver.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses to stop. It may then still write to the memory, and the driver
    /// has to reset the device.
    pub fn suspend_vhost(&self) -> io::Result<()> {
        let results = self.kernel.iter().map(|service| service.withdraw());
        // An error of one pair does not leave the others in the kernel.
        let result = results.fold(Ok(()), Result::and);
        self.wake_for_vhost();
        result
    }

    /// Ensures that the host kernel does not access the guest memory while the device is at rest.
    ///
    /// # Errors
    ///
    /// Fails if the kernel has kept queues after an error, and still does not return them.
    pub fn release_vhost(&self) -> io::Result<()> {
        let results = self.kernel.iter().map(|service| service.release());
        results.fold(Ok(()), Result::and)
    }

    /// Lets the host kernel continue after [`Self::suspend_vhost`].
    pub fn resume_vhost(&self) {
        self.kernel.iter().for_each(|service| service.permit());
        self.wake_for_vhost();
    }

    /// Tells the host kernel which files are attached to the guest memory now. After this call, it
    /// does not access a file that was detached before.
    ///
    /// # Errors
    ///
    /// Fails if the kernel refuses the request. It may then still access the previous files, which
    /// stay mapped.
    pub fn update_vhost_memory(&self) -> io::Result<()> {
        let results = self.kernel.iter().map(|service| service.update_memory());
        results.fold(Ok(()), Result::and)
    }

    /// Wakes the tasks after a change of the kernel service.
    fn wake_for_vhost(&self) {
        if !self.kernel.is_empty() {
            self.runner.wake();
        }
    }

    /// Announces the MAC address of the guest on the network of the host, after a migration from
    /// another host. If the VM is paused, this happens when it resumes.
    ///
    /// A userspace network stack needs no announcement, because it belongs to this VM only.
    pub fn announce(&self) {
        self.must_announce.store(true, Ordering::Relaxed);
        self.runner.wake();
    }

    /// Replaces the metadata document. This has no effect if the metadata service is disabled.
    pub fn replace_metadata(&self, metadata: &Arc<Value>) {
        if let Some(service) = &self.metadata {
            let mut service = service.lock().unwrap_or_else(PoisonError::into_inner);
            service.replace(Arc::clone(metadata));
        }
    }

    /// Returns the egress filter, if there is one.
    #[must_use]
    pub fn filter(&self) -> Option<&PacketFilter> {
        self.filter.as_deref()
    }

    /// Returns the rate limits.
    #[must_use]
    pub fn limits(&self) -> &NetworkLimits {
        &self.limits
    }

    /// Applies rate limits that have changed: ends the current pause and wakes the task.
    pub fn apply_limits(&self) {
        self.limits.receive.end_pause();
        self.limits.send.end_pause();
        self.runner.wake();
    }

    /// Returns the traffic since the device was created, or `None` for a device with vhost-net,
    /// because the host kernel counts frames only for the tap device.
    #[must_use]
    pub fn activity(&self) -> Option<NetworkActivity> {
        if !self.kernel.is_empty() {
            return None;
        }
        let mut activity = NetworkActivity::default();
        for counters in &self.counters {
            counters.received.add_to(&mut activity.received);
            counters.sent.add_to(&mut activity.sent);
        }
        activity.received.throttled = self.limits.receive.throttled();
        activity.sent.throttled = self.limits.send.throttled();
        Some(activity)
    }
}

/// Returns the size of a frame without its virtio header.
fn size_on_network(size: ByteSize) -> ByteSize {
    size.checked_sub(HEADER_SIZE).unwrap_or(ByteSize::ZERO)
}

impl Device for Network {
    fn kind(&self) -> DeviceKind {
        DeviceKind::Network
    }

    fn features(&self) -> u64 {
        let mtu = self.settings.mtu.map_or(0, |_| FEATURE_MTU);
        FEATURE_MAC_ADDRESS
            | FEATURE_MERGEABLE_BUFFERS
            | mtu
            | self.link.offload_features()
            | self.pairs.features()
    }

    fn queue_sizes(&self) -> &[u16] {
        &self.queue_sizes
    }

    fn read_configuration(&self, offset: u64, data: &mut [u8]) {
        let configuration = NetworkConfiguration {
            mac_address: self.settings.mac_address.octets(),
            status: 0,
            max_queue_pairs: match self.pairs.count() {
                1 => 0,
                count => count,
            },
            mtu: self.settings.mtu.unwrap_or(0),
        };
        read_registers(configuration.as_bytes(), offset, data);
    }

    fn commanded_settings(&self) -> Vec<u8> {
        match self.pairs.selected() {
            1 => Vec::new(),
            count => count.to_le_bytes().into(),
        }
    }

    fn restore_commanded_settings(&self, saved: &[u8]) -> bool {
        let count = match saved {
            [] => 1,
            [low, high] => u16::from_le_bytes([*low, *high]),
            _ => return false,
        };
        let selected = self.pairs.select(count);
        let selected = selected.inspect_err(|error| {
            log::error!("cannot restore the {count} queue pairs of a network: {error}");
        });
        selected.is_ok()
    }

    fn runner(&self) -> &SessionRunner {
        &self.runner
    }

    fn start(&self, session: Session) -> io::Result<()> {
        if !self.kernel.is_empty()
            && let Err(error) = session.use_interrupt_events()
        {
            // The kernel cannot serve the queues without events, so the tasks serve them.
            log::warn!("cannot create the events that vhost-net needs: {error}");
        }
        let roles = self.pairs.roles(session.features);
        let pair_of = |queue| roles.pair_of(queue);
        self.runner
            .start_groups(session, pair_of, |session, sources| {
                let pair = session.queues.first();
                let pair = pair.map_or(0, |queue| roles.pair_of(queue.index));
                let link = LinkQueue::new(Arc::clone(&self.link), pair);
                let is_first_tap = pair == 0 && matches!(*self.link, Link::Tap(_));
                let announcer = is_first_tap.then(|| {
                    let request = Arc::clone(&self.must_announce);
                    Announcer::new(request, link.clone(), self.settings.mac_address)
                });
                NetworkTask::new(
                    session,
                    PairParts {
                        roles,
                        pairs: Arc::clone(&self.pairs),
                        link,
                        announcer,
                        limits: self.limits.clone(),
                        filter: self.filter.clone(),
                        metadata: self.metadata.clone(),
                        lease: self.lease,
                        counters: self.counters.get(pair).cloned().unwrap_or_default(),
                        kernel: self.kernel.get(pair).cloned(),
                    },
                    sources,
                )
            })
    }

    fn forget_driver(&self) {
        // The next driver starts with one pair.
        if self.pairs.selected() != 1
            && let Err(error) = self.pairs.select(1)
        {
            log::error!("cannot reset the queue pairs of a network: {error}");
        }
    }
}
