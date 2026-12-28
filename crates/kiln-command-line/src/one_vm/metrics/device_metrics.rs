//! The metrics of the devices of a VM.

use kiln_metrics::{Exposition, Family, Value};

use super::Numbers;

impl Numbers<'_> {
    /// Writes a metric for all devices of a type, such as disks. `values` returns the numbers of
    /// one device, each with a label if there are several.
    fn write_each<'entry, Entry: 'entry, const COUNT: usize>(
        &self,
        family: &mut Family<'_>,
        (kind, entries): (&str, &'entry [(String, Entry)]),
        values: impl Fn(&'entry Entry) -> [(Option<(&'static str, &'static str)>, Value); COUNT],
    ) {
        for (id, entry) in entries {
            for (label, value) in values(entry) {
                let labels = [("vm", self.name), (kind, id)];
                let labels: Vec<_> = labels.into_iter().chain(label).collect();
                family.sample(&labels, value);
            }
        }
    }

    /// Writes the metrics of the disks.
    pub(super) fn write_disks(&self, document: &mut Exposition) {
        let disks = ("disk", &*self.activity.disks);
        let operation = |name| Some(("operation", name));
        let mut sizes = document.gauge("kiln_disk_size_bytes", "Size of the disk.");
        for (id, size) in &self.disk_sizes {
            sizes.sample(&[("vm", self.name), ("disk", id)], *size);
        }
        let mut operations = document.counter(
            "kiln_disk_operations_total",
            "Completed requests of the guest.",
        );
        self.write_each(&mut operations, disks, |disk| {
            [
                (operation("read"), disk.read.count.into()),
                (operation("write"), disk.written.count.into()),
                (operation("flush"), disk.flushes.into()),
            ]
        });
        let mut sizes =
            document.counter("kiln_disk_bytes_total", "Data of the completed requests.");
        self.write_each(&mut sizes, disks, |disk| {
            [
                (operation("read"), disk.read.size.into()),
                (operation("write"), disk.written.size.into()),
            ]
        });
        let mut failures = document.counter(
            "kiln_disk_failures_total",
            "Failed requests, by their cause.",
        );
        self.write_each(&mut failures, disks, |disk| {
            [
                (Some(("cause", "guest")), disk.invalid_requests.into()),
                (Some(("cause", "host")), disk.failures.into()),
            ]
        });
        let mut throttled = document.counter(
            "kiln_disk_throttled_seconds_total",
            "Time during which the rate limits blocked requests.",
        );
        self.write_each(&mut throttled, disks, |disk| {
            [(None, disk.throttled.into())]
        });
    }

    /// Writes the metrics of the pmem devices.
    pub(super) fn write_pmem(&self, document: &mut Exposition) {
        let pmem = ("pmem", &*self.activity.pmem);
        let mut syncs = document.counter(
            "kiln_pmem_syncs_total",
            "Completed syncs of the image for the flushes of the guest.",
        );
        self.write_each(&mut syncs, pmem, |device| [(None, device.syncs.into())]);
        let mut failures = document.counter("kiln_pmem_failures_total", "Failed syncs.");
        self.write_each(&mut failures, pmem, |device| {
            [(None, device.failures.into())]
        });
        let mut throttled = document.counter(
            "kiln_pmem_throttled_seconds_total",
            "Time during which the rate limit blocked flushes.",
        );
        self.write_each(&mut throttled, pmem, |device| {
            [(None, device.throttled.into())]
        });
    }

    /// Writes the metrics of the network cards.
    pub(super) fn write_networks(&self, document: &mut Exposition) {
        let networks = ("network", &*self.activity.networks);
        let receive = Some(("direction", "receive"));
        let send = Some(("direction", "send"));
        let mut frames = document.counter(
            "kiln_network_frames_total",
            "Frames that the guest received or sent.",
        );
        self.write_each(&mut frames, networks, |card| {
            [
                (receive, card.received.frames.count.into()),
                (send, card.sent.frames.count.into()),
            ]
        });
        let mut sizes = document.counter(
            "kiln_network_bytes_total",
            "Data of the received and sent frames.",
        );
        self.write_each(&mut sizes, networks, |card| {
            [
                (receive, card.received.frames.size.into()),
                (send, card.sent.frames.size.into()),
            ]
        });
        let mut lost = document.counter(
            "kiln_network_lost_frames_total",
            "Frames dropped because a queue was full or the host rejected them.",
        );
        self.write_each(&mut lost, networks, |card| {
            [
                (receive, card.received.lost.into()),
                (send, card.sent.lost.into()),
            ]
        });
        let mut refused = document.counter(
            "kiln_network_refused_frames_total",
            "Frames that the egress rules blocked.",
        );
        self.write_each(&mut refused, networks, |card| {
            [(None, card.sent.refused.into())]
        });
        let mut throttled = document.counter(
            "kiln_network_throttled_seconds_total",
            "Time during which the rate limits blocked frames.",
        );
        self.write_each(&mut throttled, networks, |card| {
            [
                (receive, card.received.throttled.into()),
                (send, card.sent.throttled.into()),
            ]
        });
    }

    /// Writes the metrics of the shared directories.
    pub(super) fn write_shares(&self, document: &mut Exposition) {
        let shares = ("share", &*self.activity.shares);
        let mut running = document.gauge(
            "kiln_share_server_running",
            "1 while the file server is usable, otherwise 0.",
        );
        self.write_each(&mut running, shares, |share| {
            [(None, u64::from(share.is_server_running).into())]
        });
        let mut requests = document.counter(
            "kiln_share_requests_total",
            "Requests of the guest with a reply of the file server.",
        );
        self.write_each(&mut requests, shares, |share| {
            [(None, share.requests.into())]
        });
        let mut sizes = document.counter(
            "kiln_share_bytes_total",
            "Data of the replies that the guest received and of the requests that it sent.",
        );
        self.write_each(&mut sizes, shares, |share| {
            [
                (Some(("direction", "receive")), share.received.into()),
                (Some(("direction", "send")), share.sent.into()),
            ]
        });
        let mut failures = document.counter(
            "kiln_share_failures_total",
            "Requests that failed because the file server was unusable.",
        );
        self.write_each(&mut failures, shares, |share| {
            [(None, share.failures.into())]
        });
    }

    /// Writes the metrics of the vsock device.
    pub(super) fn write_vsock(&self, document: &mut Exposition) {
        let Some(vsock) = &self.activity.vsock else {
            return;
        };
        let vm = ("vm", self.name);
        document
            .gauge("kiln_vsock_open_connections", "Open connections.")
            .sample(&[vm], vsock.connections);
        let mut begun = document.counter(
            "kiln_vsock_connections_total",
            "Connections, by the side that opened them.",
        );
        begun.sample(&[vm, ("begun_by", "guest")], vsock.begun_by_guest);
        begun.sample(&[vm, ("begun_by", "host")], vsock.begun_by_host);
        let mut sizes = document.counter(
            "kiln_vsock_bytes_total",
            "Data that the guest received or sent.",
        );
        sizes.sample(&[vm, ("direction", "receive")], vsock.received);
        sizes.sample(&[vm, ("direction", "send")], vsock.sent);
    }

    /// Writes the size of the balloon, and the memory statistics of the guest.
    pub(super) fn write_balloon(&self, document: &mut Exposition) {
        let Some(balloon) = &self.balloon else {
            return;
        };
        let vm = ("vm", self.name);
        document
            .gauge(
                "kiln_balloon_requested_bytes",
                "Target size of the balloon.",
            )
            .sample(&[vm], balloon.target);
        document
            .gauge("kiln_balloon_bytes", "Current size of the balloon.")
            .sample(&[vm], balloon.size);
        let guest = balloon.statistics.unwrap_or_default();
        for (name, help, size) in [
            (
                "kiln_guest_memory_total_bytes",
                "Total memory of the guest's kernel.",
                guest.total,
            ),
            (
                "kiln_guest_memory_free_bytes",
                "Free memory of the guest.",
                guest.free,
            ),
            (
                "kiln_guest_memory_available_bytes",
                "Memory available to programs in the guest without swapping.",
                guest.available,
            ),
            (
                "kiln_guest_memory_file_caches_bytes",
                "Page cache of the guest.",
                guest.file_caches,
            ),
        ] {
            if let Some(size) = size {
                document.gauge(name, help).sample(&[vm], size);
            }
        }
        let count = |document: &mut Exposition, name, help, values: [(_, Option<Value>); 2]| {
            let mut family = document.counter(name, help);
            for (label, value) in values {
                if let Some(value) = value {
                    family.sample(&[vm, label], value);
                }
            }
        };
        count(
            document,
            "kiln_guest_swapped_bytes_total",
            "Data that the guest swapped in or out.",
            [
                (("direction", "in"), guest.swapped_in.map(Value::from)),
                (("direction", "out"), guest.swapped_out.map(Value::from)),
            ],
        );
        count(
            document,
            "kiln_guest_page_faults_total",
            "Page faults in the guest. Major faults required disk I/O.",
            [
                (("kind", "major"), guest.major_faults.map(Value::from)),
                (("kind", "minor"), guest.minor_faults.map(Value::from)),
            ],
        );
        if let Some(kills) = guest.out_of_memory_kills {
            document
                .counter(
                    "kiln_guest_out_of_memory_kills_total",
                    "Processes that the guest's OOM killer has killed.",
                )
                .sample(&[vm], kills);
        }
    }
}
