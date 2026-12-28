//! Validation of the complete spec, after the values of the individual fields have been parsed.

use std::collections::BTreeSet;
use std::path::Path;

use kiln_units::ByteSize;

use crate::descriptors::{PassedPath, descriptor_in};
use crate::error::{Problem, Step};
use crate::{
    BootSpec, DiskSpec, NetworkBackend, NetworkSpec, SerialOutput, SerialSpec, SpecError, VmSpec,
    VsockSpec, metadata,
};

/// The page size of the guest.
pub(crate) const PAGE_SIZE: ByteSize = ByteSize::from_kib(4);

/// The minimum of `serial.keep`.
const MIN_KEPT_OUTPUT: ByteSize = ByteSize::from_kib(64);

/// The maximum number of I/O threads.
const MAX_WORKERS: u32 = 64;

/// The maximum number of queues of a disk, and of queue pairs of a network card. Each needs open
/// files and interrupt vectors.
const MAX_QUEUES: u32 = 64;

/// The maximum length of the name of a VM or a device.
const MAX_NAME_LENGTH: usize = 63;

/// Checks that a spec with firmware has none of the settings that belong to the direct boot of a
/// kernel. The firmware would silently ignore them.
fn check_firmware(boot: &BootSpec) -> Result<(), SpecError> {
    let fields = [
        ("kernel", boot.kernel.is_some()),
        ("initramfs", boot.initramfs.is_some()),
        ("arguments", boot.arguments.is_some()),
        ("extra_arguments", boot.extra_arguments.is_some()),
    ];
    for (name, is_set) in fields {
        if is_set {
            let problem = "firmware reads the kernel and its arguments from the disk; remove this \
                           field or `boot.firmware`";
            return Err(SpecError::invalid(problem).within_field(name));
        }
    }
    Ok(())
}

impl VmSpec {
    /// Assigns an ID to each device without one. The ID consists of the device type and the
    /// position in the list, such as `disk0`.
    pub fn name_devices(&mut self) {
        for (position, disk) in self.disks.iter_mut().enumerate() {
            disk.id.get_or_insert_with(|| format!("disk{position}"));
        }
        for (position, network) in self.networks.iter_mut().enumerate() {
            network.id.get_or_insert_with(|| format!("net{position}"));
        }
        for (position, share) in self.shares.iter_mut().enumerate() {
            share.tag.get_or_insert_with(|| format!("share{position}"));
        }
        for (position, device) in self.vhost_user.iter_mut().enumerate() {
            device.id.get_or_insert_with(|| format!("vhost{position}"));
        }
        for (position, device) in self.pmem.iter_mut().enumerate() {
            device.id.get_or_insert_with(|| format!("pmem{position}"));
        }
        for (position, device) in self.host_devices.iter_mut().enumerate() {
            device.id.get_or_insert_with(|| format!("host{position}"));
        }
    }

    /// Checks the conditions that the types cannot express. All devices must already have IDs, see
    /// [`VmSpec::name_devices`].
    ///
    /// # Errors
    ///
    /// Fails with the first invalid field.
    pub fn validate(&self) -> Result<(), SpecError> {
        if let Some(name) = &self.name {
            check_name(name).map_err(|error| error.within_field("name"))?;
        }
        self.check_boot()
            .map_err(|error| error.within_field("boot"))?;
        self.cpu
            .check(&self.memory)
            .map_err(|error| error.within_field("cpu"))?;
        self.memory
            .validate()
            .and_then(|()| self.memory.check_pages(self))
            .map_err(|error| error.within_field("memory"))?;
        if let Some(balloon) = &self.balloon {
            balloon
                .check(&self.memory)
                .map_err(|error| error.within_field("balloon"))?;
        }
        check_count(self.io.workers, MAX_WORKERS)
            .map_err(|error| error.within_field("workers").within_field("io"))?;
        self.check_device_ids()?;
        self.check_shares()?;
        self.check_vhost_user()?;
        self.check_pmem()?;
        self.check_host_devices()?;
        self.check_rate_limits()?;
        self.check_deadline()?;
        self.check_panic_files()?;
        for (position, disk) in self.disks.iter().enumerate() {
            disk.check()
                .and_then(|()| disk.check_server())
                .and_then(|()| disk.check_layer_server())
                .and_then(|()| disk.check_direct_io())
                .and_then(|()| disk.check_format())
                .and_then(|()| disk.check_rate_limits(&self.rate_limits))
                .map_err(|error| error.within(Step::Entry(position)).within_field("disks"))?;
        }
        for (position, network) in self.networks.iter().enumerate() {
            network
                .check()
                .and_then(|()| network.check_rate_limits(&self.rate_limits))
                .and_then(|()| self.check_vhost(network))
                .map_err(|error| error.within(Step::Entry(position)).within_field("networks"))?;
        }
        if let Some(vsock) = &self.vsock {
            vsock.check().map_err(|error| error.within_field("vsock"))?;
        }
        if let Some(metadata) = &self.metadata {
            metadata::check(metadata, &self.networks)
                .map_err(|error| error.within_field("metadata"))?;
        }
        self.serial
            .check()
            .map_err(|error| error.within_field("serial"))
    }

    /// Checks the boot settings.
    fn check_boot(&self) -> Result<(), SpecError> {
        let boot = &self.boot;
        if boot.firmware.is_some() {
            return check_firmware(boot);
        }
        if boot.kernel.is_none() {
            return Err(SpecError::new(Problem::MissingField).within_field("kernel"));
        }
        let arguments = [
            ("arguments", &boot.arguments),
            ("extra_arguments", &boot.extra_arguments),
        ];
        for (name, arguments) in arguments {
            if arguments.as_ref().is_some_and(|text| text.contains('\0')) {
                let error =
                    SpecError::invalid("the kernel command line cannot contain a zero byte");
                return Err(error.within_field(name));
            }
        }
        Ok(())
    }

    /// Checks that a network card with vhost-net uses no function that requires Kiln to handle each
    /// frame or to change the guest memory.
    fn check_vhost(&self, network: &NetworkSpec) -> Result<(), SpecError> {
        let limits = [&network.receive_rate_limit, &network.send_rate_limit];
        let is_limited =
            network.rate_limit_group.is_some() || limits.into_iter().any(Option::is_some);
        let problem = if !network.vhost {
            return Ok(());
        } else if network.backend != NetworkBackend::Tap {
            "vhost-net requires the `backend` `tap`, because it applies no network policy"
        } else if is_limited {
            "vhost-net applies no rate limits; limit the tap device instead, for example with `tc`"
        } else if self.metadata.is_some() {
            "vhost-net does not support the metadata service; remove `metadata`"
        } else if self.memory.max.is_some() {
            "vhost-net does not support memory hotplug; remove `memory.max`"
        } else {
            return Ok(());
        };
        Err(SpecError::invalid(problem).within_field("vhost"))
    }

    /// Checks that the device IDs are unique, because the API identifies devices by their IDs.
    fn check_device_ids(&self) -> Result<(), SpecError> {
        let disks = self.disks.iter().map(|disk| &disk.id).enumerate();
        let networks = self.networks.iter().map(|network| &network.id).enumerate();
        let disks = disks.map(|(position, id)| ("disks", position, id));
        let networks = networks.map(|(position, id)| ("networks", position, id));
        let back_ends = self.vhost_user.iter().map(|device| &device.id).enumerate();
        let back_ends = back_ends.map(|(position, id)| ("vhost_user", position, id));
        let pmem = self.pmem.iter().map(|device| &device.id).enumerate();
        let pmem = pmem.map(|(position, id)| ("pmem", position, id));
        let host = self
            .host_devices
            .iter()
            .map(|device| &device.id)
            .enumerate();
        let host = host.map(|(position, id)| ("host_devices", position, id));
        let ids = disks.chain(networks).chain(back_ends);
        let ids = ids.chain(pmem).chain(host);
        let mut known = BTreeSet::new();
        for (kind, position, id) in ids {
            let Some(id) = id else { continue };
            let checked = check_name(id).and_then(|()| {
                let is_new = known.insert(id);
                let error = || SpecError::invalid(format!("another device has the ID `{id}`"));
                is_new.then_some(()).ok_or_else(error)
            });
            checked.map_err(|error| {
                let entry = error.within_field("id").within(Step::Entry(position));
                entry.within_field(kind)
            })?;
        }
        Ok(())
    }
}

impl SerialSpec {
    /// Checks that all required fields for the type of output are set, and no unsupported ones.
    fn check(&self) -> Result<(), SpecError> {
        self.check_path()
            .map_err(|error| error.within_field("path"))?;
        self.check_kept_size()
            .map_err(|error| error.within_field("keep"))?;
        self.check_rate_limit()
            .map_err(|error| error.within_field("rate_limit"))
    }

    /// Checks the rate limit of the output.
    fn check_rate_limit(&self) -> Result<(), SpecError> {
        let Some(limit) = &self.rate_limit else {
            return Ok(());
        };
        if self.output == SerialOutput::None {
            return Err(SpecError::invalid(
                "`output` is `none`, so there is no output to limit",
            ));
        }
        if limit.operations.is_some() {
            let error = SpecError::invalid("only `bandwidth` applies to console output");
            return Err(error.within_field("operations"));
        }
        limit.check()
    }

    /// Checks the path.
    fn check_path(&self) -> Result<(), SpecError> {
        match (self.output, &self.path) {
            (SerialOutput::File | SerialOutput::Fifo, None) => {
                Err(SpecError::new(Problem::MissingField))
            }
            (SerialOutput::Terminal | SerialOutput::None, Some(_)) => Err(SpecError::invalid(
                "only the outputs `file` and `fifo` have a path",
            )),
            (SerialOutput::File | SerialOutput::Fifo, Some(_)) | (_, None) => Ok(()),
        }
    }

    /// Checks the retained size of the output.
    fn check_kept_size(&self) -> Result<(), SpecError> {
        match (self.output, self.keep) {
            (SerialOutput::Fifo | SerialOutput::None, Some(_)) => {
                Err(SpecError::invalid("only a file can retain output"))
            }
            (_, Some(size)) if size < MIN_KEPT_OUTPUT => Err(SpecError::invalid(format!(
                "{size} is too small: must be at least {MIN_KEPT_OUTPUT}"
            ))),
            _ => Ok(()),
        }
    }
}

/// Returns whether a disk can have this size, which consists of whole sectors.
fn is_disk_size(size: ByteSize) -> bool {
    size > ByteSize::ZERO && size.is_multiple_of(ByteSize::from_bytes(512))
}

impl DiskSpec {
    /// Checks that only a writable disk has an overlay, that it has at most one, and that a disk
    /// with layers or a size has one. Also checks the number of queues.
    fn check(&self) -> Result<(), SpecError> {
        check_count(self.queues, MAX_QUEUES).map_err(|error| error.within_field("queues"))?;
        let error = if self.has_overlay() && self.read_only {
            let problem = "a `read_only` disk cannot have an overlay";
            let field = match self.overlay {
                Some(_) => "overlay",
                None => "temporary_overlay",
            };
            SpecError::invalid(problem).within_field(field)
        } else if self.overlay.is_some() && self.temporary_overlay.is_some() {
            let problem = "`overlay` and `temporary_overlay` are mutually exclusive";
            SpecError::invalid(problem).within_field("temporary_overlay")
        } else if !self.has_overlay() && !self.layers.is_empty() {
            let problem = "a disk with layers requires an `overlay` for the writes of the guest";
            SpecError::invalid(problem).within_field("layers")
        } else if !self.has_overlay() && self.size.is_some() {
            let problem = "only a disk with an overlay can be larger than its image; extend the \
                           image itself, for example with `truncate`";
            SpecError::invalid(problem).within_field("size")
        } else if let Some(size) = self.size.filter(|size| !is_disk_size(*size)) {
            let problem = format!("{size} is not a positive multiple of 512 bytes");
            SpecError::invalid(problem).within_field("size")
        } else {
            return Ok(());
        };
        Err(error)
    }
}

impl NetworkSpec {
    /// Checks that the name of a tap device is set if and only if the backend requires one, and
    /// that the backend supports the other fields.
    fn check(&self) -> Result<(), SpecError> {
        self.check_queues()
            .map_err(|error| error.within_field("queues"))?;
        self.check_socket()?;
        let error = match (self.backend, &self.tap) {
            (NetworkBackend::Tap, None) => SpecError::new(Problem::MissingField),
            (NetworkBackend::Automatic, Some(_)) => {
                SpecError::invalid("Kiln creates the tap device for the `backend` `automatic`")
            }
            (NetworkBackend::Tap, Some(_)) => {
                self.check_reach()?;
                return self.check_ports();
            }
            (NetworkBackend::User, Some(_)) => {
                SpecError::invalid("the `backend` `user` does not use a tap device")
            }
            (NetworkBackend::Automatic | NetworkBackend::User, None) => return self.check_ports(),
        };
        Err(error.within_field("tap"))
    }

    /// Checks that the backend supports the number of queue pairs.
    fn check_queues(&self) -> Result<(), SpecError> {
        check_count(self.queues, MAX_QUEUES)?;
        let is_passed = |tap: &String| descriptor_in(Path::new(tap)).is_some();
        if self.queues == 1 {
            Ok(())
        } else if self.backend == NetworkBackend::User {
            let problem = "the `backend` `user` supports only one queue pair";
            Err(SpecError::invalid(problem))
        } else if self.tap.as_ref().is_some_and(is_passed) {
            let problem =
                "a tap device that is passed as a file descriptor has only one queue pair";
            Err(SpecError::invalid(problem))
        } else {
            Ok(())
        }
    }

    /// Checks that a socket is set only for the backend that connects to it, and that no other
    /// field configures the program at the socket.
    fn check_socket(&self) -> Result<(), SpecError> {
        let (problem, field) = if self.socket.is_none() {
            return Ok(());
        } else if self.backend != NetworkBackend::User {
            ("only the `backend` `user` uses a `socket`", "socket")
        } else if !self.ports.is_empty() {
            let problem = "the program at `socket` publishes the ports, so set them in its options";
            (problem, "ports")
        } else {
            return Ok(());
        };
        Err(SpecError::invalid(problem).within_field(field))
    }

    /// Checks that the backend supports published ports, and that each port of the host is used
    /// only once.
    fn check_ports(&self) -> Result<(), SpecError> {
        if self.ports.is_empty() {
            return Ok(());
        }
        if self.backend != NetworkBackend::User {
            let error = SpecError::invalid("only the `backend` `user` supports published ports");
            return Err(error.within_field("ports"));
        }
        let mut known = BTreeSet::new();
        for (position, port) in self.ports.iter().enumerate() {
            if !known.insert((port.protocol, port.address, port.host)) {
                let error = SpecError::invalid(format!(
                    "`{port}` uses a port of the host that is already published"
                ));
                return Err(error.within(Step::Entry(position)).within_field("ports"));
            }
        }
        Ok(())
    }

    /// Rejects a network policy for a tap device that Kiln did not create, because Kiln could not
    /// enforce it.
    fn check_reach(&self) -> Result<(), SpecError> {
        if !self.has_rules() {
            return Ok(());
        }
        let problem = "Kiln enforces a network policy only with the `backend` `automatic` or \
                       `user`; write `[\"everything\"]` if the tap device needs no policy, or if the \
                       host enforces one";
        Err(SpecError::invalid(problem).within_field("reach"))
    }
}

impl VsockSpec {
    /// Checks the sockets and the CID. The CIDs below 3 are reserved, and the highest CID is a
    /// wildcard.
    fn check(&self) -> Result<(), SpecError> {
        if self.socket.is_none() {
            return Err(SpecError::new(Problem::MissingField).within_field("socket"));
        }
        let mut ports = self.host_ports.iter();
        if let Some((port, _)) = ports.find(|(_, path)| PassedPath::parse(path).is_some()) {
            let error = SpecError::invalid(
                "Kiln connects to this socket for each connection of the guest, so this must be \
                 a path",
            );
            let error = error.within_field(&port.to_string());
            return Err(error.within_field("host_ports"));
        }
        if (3..u32::MAX).contains(&self.cid) {
            return Ok(());
        }
        let error = SpecError::invalid(format!(
            "{} is not a valid guest CID: must be from 3 to 4294967294",
            self.cid
        ));
        Err(error.within_field("cid"))
    }
}

/// Checks the name of a VM or a device. Kiln uses names in file paths and URLs.
///
/// # Errors
///
/// Fails if the name is empty, too long, or contains an invalid character.
pub fn check_name(name: &str) -> Result<(), SpecError> {
    let is_allowed = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte);
    let is_valid = name.len() <= MAX_NAME_LENGTH
        && name.starts_with(|first: char| first.is_ascii_alphanumeric())
        && name.bytes().all(is_allowed);
    is_valid.then_some(()).ok_or_else(|| {
        SpecError::invalid(format!(
            "a name has 1 to {MAX_NAME_LENGTH} letters, digits, `-`, `_` and `.`, and starts \
             with a letter or a digit"
        ))
    })
}

/// Checks that a count is at least 1 and at most `max`.
pub(crate) fn check_count(count: u32, max: u32) -> Result<(), SpecError> {
    let is_valid = (1..=max).contains(&count);
    let error = || SpecError::invalid(format!("{count} is invalid: must be from 1 to {max}"));
    is_valid.then_some(()).ok_or_else(error)
}
