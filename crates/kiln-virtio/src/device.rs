//! The back end of a device, which implements its device type.

use std::fmt::{self, Debug, Display, Formatter};
use std::io;
use std::sync::Arc;

use kiln_interrupts::{InterruptError, InterruptSignal};

use crate::{ActiveQueue, DriverSignal, ReturningQueues, SessionRunner};

/// Feature bits that do not depend on the device type.
pub mod features {
    /// `VIRTIO_F_INDIRECT_DESC`: a chain can use an indirect descriptor table.
    pub const INDIRECT_DESCRIPTORS: u64 = 1 << 28;
    /// `VIRTIO_F_EVENT_IDX`: each side names the chain of which it wants the next notification.
    pub const EVENT_INDEX: u64 = 1 << 29;
    /// `VIRTIO_F_VERSION_1`: the device conforms to version 1 of the specification. A driver must
    /// accept this feature, because Kiln has no legacy devices.
    pub const VERSION_1: u64 = 1 << 32;
    /// Features that the queues of Kiln provide for every device.
    pub(crate) const OF_EVERY_DEVICE: u64 = INDIRECT_DESCRIPTORS | EVENT_INDEX | VERSION_1;
}

/// A virtio device type.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DeviceKind {
    /// Network card.
    Network,
    /// Block device.
    Block,
    /// Entropy source.
    Entropy,
    /// Memory balloon.
    Balloon,
    /// Socket device for connections between guest and host.
    Vsock,
    /// Memory device for memory hotplug.
    Memory,
    /// File system device for a shared host directory.
    FileSystem,
    /// Console.
    Console,
    /// SCSI host bus adapter.
    Scsi,
    /// Sound card.
    Sound,
    /// I2C adapter.
    I2c,
    /// GPIO controller.
    Gpio,
    /// Persistent memory: a file that the guest accesses as memory.
    Pmem,
}

impl DeviceKind {
    /// Returns the device ID from the virtio specification.
    pub(crate) fn number(self) -> u16 {
        match self {
            Self::Network => 1,
            Self::Block => 2,
            Self::Console => 3,
            Self::Entropy => 4,
            Self::Balloon => 5,
            Self::Scsi => 8,
            Self::Vsock => 19,
            Self::Memory => 24,
            Self::Sound => 25,
            Self::FileSystem => 26,
            Self::Pmem => 27,
            Self::I2c => 34,
            Self::Gpio => 41,
        }
    }

    /// Returns whether the device-specific registers may differ after a restore. The drivers of
    /// these device types read the registers again after a configuration interrupt or a transport
    /// reset event. All other drivers read them once, so their content must not change.
    pub(crate) fn has_machine_specific_registers(self) -> bool {
        match self {
            Self::Network
            | Self::Block
            | Self::Entropy
            | Self::FileSystem
            | Self::Console
            | Self::Scsi
            | Self::Sound
            | Self::I2c
            | Self::Gpio
            | Self::Pmem => false,
            // The CID of the vsock device, which the driver reads again after a transport reset
            // event, and the target sizes of the balloon and the memory device.
            Self::Vsock | Self::Balloon | Self::Memory => true,
        }
    }

    /// Returns the closest PCI class code: class, subclass and programming interface.
    pub(crate) fn pci_class(self) -> [u8; 3] {
        match self {
            Self::Network => [0x02, 0x00, 0x00],
            Self::Block | Self::FileSystem => [0x01, 0x80, 0x00],
            Self::Scsi => [0x01, 0x00, 0x00],
            Self::Sound => [0x04, 0x01, 0x00],
            Self::Entropy | Self::Balloon | Self::Memory | Self::I2c | Self::Gpio | Self::Pmem => {
                [0x00, 0xff, 0x00]
            }
            Self::Vsock | Self::Console => [0x07, 0x80, 0x00],
        }
    }
}

/// The name of the device type in log messages.
impl Display for DeviceKind {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Network => "virtio-net",
            Self::Block => "virtio-blk",
            Self::Entropy => "virtio-rng",
            Self::Balloon => "virtio-balloon",
            Self::Vsock => "vsock",
            Self::Memory => "virtio-mem",
            Self::FileSystem => "virtio-fs",
            Self::Console => "virtio-console",
            Self::Scsi => "virtio-scsi",
            Self::Sound => "virtio-sound",
            Self::I2c => "virtio-i2c",
            Self::Gpio => "virtio-gpio",
            Self::Pmem => "virtio-pmem",
        })
    }
}

/// The back end of a device.
///
/// A device implements at least its type, its queues, and the start of a task that serves them. The
/// other methods have defaults for a device without features and registers. The guide
/// `docs/writing-a-device.md` describes all parts of a new device.
///
/// The methods run on the vCPU thread that accesses the registers, so no method may block. The
/// guest controls every offset, length and value.
pub trait Device: Debug + Send + Sync {
    /// Returns the device type.
    fn kind(&self) -> DeviceKind;

    /// Returns the offered features of the device type. The transport adds those of
    /// [`Self::queue_features`].
    fn features(&self) -> u64 {
        0
    }

    /// Returns the offered features of the queues, which are in [`features`]. Only a device whose
    /// queues are not served by a [`Queue`](crate::Queue) has other ones than the default. They
    /// must include [`features::VERSION_1`].
    fn queue_features(&self) -> u64 {
        features::OF_EVERY_DEVICE
    }

    /// Returns the maximum size of each queue, a power of two. The result never changes.
    fn queue_sizes(&self) -> &[u16];

    /// Reads from the device-specific registers. `data` is zeroed by the caller, and bytes without
    /// a register must remain zero.
    fn read_configuration(&self, _offset: u64, _data: &mut [u8]) {}

    /// Returns the size of the device-specific registers that a driver with these features can
    /// read. The others may differ after a restore, so a new version of a device can add registers
    /// for a new feature.
    fn readable_registers(&self, _features: u64) -> usize {
        usize::MAX
    }

    /// Writes to the device-specific registers.
    fn write_configuration(&self, _offset: u64, _data: &[u8]) {}

    /// Restores the registers that the driver wrote before the snapshot. `saved` is the content of
    /// the device-specific registers from offset zero.
    fn restore_configuration(&self, _saved: &[u8]) {}

    /// Returns the settings that the driver has made with commands instead of registers, in a
    /// format of the device. A snapshot contains them.
    fn commanded_settings(&self) -> Vec<u8> {
        Vec::new()
    }

    /// Restores the settings of [`Self::commanded_settings`]. They are untrusted. Returns whether
    /// they are valid for this device.
    fn restore_commanded_settings(&self, saved: &[u8]) -> bool {
        saved.is_empty()
    }

    /// Returns the runner of the tasks that serve the driver.
    fn runner(&self) -> &SessionRunner;

    /// Starts to serve the driver. The queues may already contain chains without a pending
    /// notification, so the device must check each queue immediately.
    ///
    /// # Errors
    ///
    /// Fails if the host cannot provide what the session needs. The device is then the same as
    /// before the call. After a lack of files or memory, the same session starts again later. After
    /// any other error, the driver has to reset the device.
    fn start(&self, session: Session) -> io::Result<()>;

    /// Requests the device to stop. The device takes no further chains, and returns each queue once
    /// none of its requests are in flight. The caller must not call this method outside a session.
    fn stop(&self) -> ReturningQueues {
        self.runner().stop()
    }

    /// Allows a stopping device to drop the requests that it cannot complete at present, because
    /// the driver no longer waits for them. The next session has a new driver.
    fn abandon_requests(&self) {}

    /// Cancels [`Self::stop`] and continues the session. `queues` is the value that
    /// [`Self::stop`] returned.
    ///
    /// # Errors
    ///
    /// Fails if the device has no requests in flight any more, and has returned a queue. It then
    /// returns the others soon.
    fn cancel_stop(&self, queues: ReturningQueues) -> Result<(), ReturningQueues> {
        self.runner().cancel_stop(queues)
    }

    /// Discards all state of the previous driver, after a device reset or before a new VM uses the
    /// device. The method is only called between sessions, and possibly before the first session.
    /// It is not called for a pause, after which the same driver continues.
    fn forget_driver(&self) {}
}

/// Copies from `registers` for [`Device::read_configuration`]. Bytes past the last register remain
/// unchanged.
pub fn read_registers(registers: &[u8], offset: u64, data: &mut [u8]) {
    let offset = usize::try_from(offset).unwrap_or(usize::MAX);
    for (byte, value) in data.iter_mut().zip(registers.iter().skip(offset)) {
        *byte = *value;
    }
}

/// The origin of a session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SessionOrigin {
    /// A driver initialised the device.
    NewDriver,
    /// The session continues after a pause. If the VM was restored from a snapshot, the pause began
    /// in another process and any time ago.
    Resumed,
}

/// Everything a device needs to serve a driver.
#[derive(Debug)]
pub struct Session {
    /// Origin of the session.
    pub origin: SessionOrigin,
    /// Features that the driver accepted.
    pub features: u64,
    /// Queues that the driver enabled, possibly not all queues of the device.
    pub queues: Vec<ActiveQueue>,
    /// Reports configuration changes and errors to the driver.
    pub signal: Arc<DriverSignal>,
}

impl Session {
    /// Gives the interrupt of each queue an event, for a back end in the kernel or in another
    /// process. Other devices should not call this method, because events make the start and the
    /// end of a VM slower.
    ///
    /// # Errors
    ///
    /// Fails if the host has no free file descriptor, or if the hypervisor refuses.
    pub fn use_interrupt_events(&self) -> Result<(), InterruptError> {
        let queues = self.queues.iter();
        InterruptSignal::use_events(queues.filter_map(|queue| queue.interrupt.as_ref()))
    }
}
