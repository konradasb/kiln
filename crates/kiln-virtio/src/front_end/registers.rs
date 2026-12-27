//! The common registers: their layout, and the values written by the driver.

use kiln_units::GuestAddress;
use serde::{Deserialize, Serialize};
use zerocopy::{Immutable, IntoBytes};

use crate::QueueLayout;
use crate::driver_signal::DriverSignalState;

/// `VIRTIO_MSI_NO_VECTOR`: no interrupt is assigned.
pub(crate) const NO_VECTOR: u16 = u16::MAX;

/// Device status: the initialisation progress of the driver, as a set of bits.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(transparent)]
pub(crate) struct DeviceStatus(pub(crate) u8);

impl DeviceStatus {
    /// `DRIVER_OK`: the driver is ready and uses the device.
    pub(crate) const DRIVER_READY: Self = Self(4);
    /// `FEATURES_OK`: the driver selected features that the device supports.
    pub(crate) const FEATURES_ACCEPTED: Self = Self(8);
    /// `DEVICE_NEEDS_RESET`: the device encountered an error. Only the device sets this bit.
    const NEEDS_RESET: Self = Self(64);

    /// Returns whether all bits of `other` are set.
    pub(crate) fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Returns the status without the bits of `other`.
    pub(crate) fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Returns the bits that a driver may set.
    pub(crate) fn of_driver(self) -> Self {
        self.without(Self::NEEDS_RESET)
    }
}

/// Registers written by the driver.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DriverRegisters {
    /// Device status.
    pub(crate) status: DeviceStatus,
    /// Selects the half of the device features to read.
    device_feature_select: u32,
    /// Selects the half of the driver features to access.
    driver_feature_select: u32,
    /// Features that the driver selected.
    pub(crate) features: u64,
    /// MSI-X vector for configuration changes.
    pub(crate) configuration_vector: u16,
    /// Selects the queue to which the queue registers refer.
    queue_select: u16,
    /// Configuration of each queue.
    pub(crate) queues: Vec<QueueSetup>,
}

/// Configuration of a queue.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct QueueSetup {
    /// Size of the queue, and addresses of its parts.
    pub(crate) layout: QueueLayout,
    /// MSI-X vector for used chains.
    pub(crate) vector: u16,
    /// Whether the driver enabled the queue.
    pub(crate) is_enabled: bool,
    /// Number of chains taken and returned, modulo 2^16, at the last stop of the device.
    pub(crate) position: u16,
}

/// Layout of the common registers, `virtio_pci_common_cfg` in the specification. All integers are
/// little-endian, like every processor that Kiln supports.
#[derive(Clone, Copy, Debug, Immutable, IntoBytes)]
#[repr(C)]
struct CommonRegisters {
    /// Selects the half of the features in `device_features`.
    device_feature_select: u32,
    /// Selected half of the device features.
    device_features: u32,
    /// Selects the half of the features in `driver_features`.
    driver_feature_select: u32,
    /// Selected half of the driver features.
    driver_features: u32,
    /// MSI-X vector for configuration changes.
    configuration_vector: u16,
    /// Number of queues.
    queue_count: u16,
    /// Device status.
    status: u8,
    /// Configuration generation.
    generation: u8,
    /// Selects the queue to which the following registers refer.
    queue_select: u16,
    /// Number of entries.
    queue_size: u16,
    /// MSI-X vector for used chains.
    queue_vector: u16,
    /// Whether the queue is enabled.
    queue_enable: u16,
    /// Index of the doorbell.
    queue_doorbell: u16,
    /// Address of the descriptor table.
    queue_descriptors: u64,
    /// Address of the available ring.
    queue_available: u64,
    /// Address of the used ring.
    queue_used: u64,
}

/// Size of the common registers in bytes.
pub(crate) const COMMON_REGISTERS_SIZE: usize = size_of::<CommonRegisters>();

impl DriverRegisters {
    /// Returns the registers after a reset.
    pub(crate) fn new(queue_sizes: &[u16]) -> Self {
        let queues = queue_sizes.iter().map(|size| QueueSetup {
            layout: QueueLayout {
                size: *size,
                descriptors: GuestAddress::default(),
                available: GuestAddress::default(),
                used: GuestAddress::default(),
            },
            vector: NO_VECTOR,
            is_enabled: false,
            position: 0,
        });
        Self {
            status: DeviceStatus::default(),
            device_feature_select: 0,
            driver_feature_select: 0,
            features: 0,
            configuration_vector: NO_VECTOR,
            queue_select: 0,
            queues: queues.collect(),
        }
    }

    /// Reads registers with an access of any width. Bytes past the last register remain unchanged.
    pub(crate) fn read(
        &self,
        offset: usize,
        data: &mut [u8],
        device_features: u64,
        signal: DriverSignalState,
    ) {
        let queue = self.queues.get(usize::from(self.queue_select));
        let layout = queue.map(|queue| queue.layout);
        let address = |of: fn(&QueueLayout) -> GuestAddress| {
            layout.as_ref().map_or(0, |layout| of(layout).as_u64())
        };
        let needs_reset = if signal.needs_reset() {
            DeviceStatus::NEEDS_RESET.0
        } else {
            0
        };
        let registers = CommonRegisters {
            device_feature_select: self.device_feature_select,
            device_features: half(device_features, self.device_feature_select),
            driver_feature_select: self.driver_feature_select,
            driver_features: half(self.features, self.driver_feature_select),
            configuration_vector: self.configuration_vector,
            // The transport limits the number of queues to 1024.
            queue_count: u16::try_from(self.queues.len()).unwrap_or(u16::MAX),
            status: self.status.0 | needs_reset,
            generation: signal.generation(),
            queue_select: self.queue_select,
            // A size of zero means that the queue does not exist.
            queue_size: layout.map_or(0, |layout| layout.size),
            queue_vector: queue.map_or(NO_VECTOR, |queue| queue.vector),
            queue_enable: queue.map_or(0, |queue| u16::from(queue.is_enabled)),
            queue_doorbell: self.queue_select,
            queue_descriptors: address(|layout| layout.descriptors),
            queue_available: address(|layout| layout.available),
            queue_used: address(|layout| layout.used),
        };
        let bytes = registers.as_bytes().iter().skip(offset);
        for (byte, value) in data.iter_mut().zip(bytes) {
            *byte = *value;
        }
    }

    /// Writes to any register except the status, whose writes have side effects. Writes that are
    /// invalid, or not permitted in the current status, are ignored.
    ///
    /// A driver must read each vector back, and so detects a nonexistent vector. `queue_sizes`
    /// contains the maximum size of each queue.
    pub(crate) fn write(&mut self, offset: usize, data: &[u8], queue_sizes: &[u16]) {
        let Some(value) = Value::new(data) else {
            return;
        };
        let has_features = self.status.contains(DeviceStatus::FEATURES_ACCEPTED);
        let vector_count = self.queues.len().saturating_add(1);
        match (offset, value) {
            (0, Value::U32(half)) => self.device_feature_select = half,
            (8, Value::U32(half)) => self.driver_feature_select = half,
            (12, Value::U32(features)) if !has_features => {
                set_half(&mut self.features, self.driver_feature_select, features);
            }
            (16, Value::U16(vector)) => {
                self.configuration_vector = existing_vector(vector, vector_count);
            }
            (22, Value::U16(queue)) => self.queue_select = queue,
            _ if has_features => {
                let queue = usize::from(self.queue_select);
                if let Some(setup) = self.queues.get_mut(queue)
                    && let Some(largest) = queue_sizes.get(queue)
                {
                    setup.write(offset, value, *largest, vector_count);
                }
            }
            _ => {}
        }
    }
}

impl QueueSetup {
    /// Writes to a queue register.
    fn write(&mut self, offset: usize, value: Value, largest: u16, vector_count: usize) {
        let layout = &mut self.layout;
        match (offset, value) {
            (24, Value::U16(size)) if size <= largest => layout.size = size,
            (26, Value::U16(vector)) => self.vector = existing_vector(vector, vector_count),
            // Only a reset disables a queue.
            (28, Value::U16(1)) => self.is_enabled = true,
            (32..56, Value::U32(_) | Value::U64(_)) => {
                let address = match offset {
                    32..40 => &mut layout.descriptors,
                    40..48 => &mut layout.available,
                    _ => &mut layout.used,
                };
                let mut whole = address.as_u64();
                match (offset % 8, value) {
                    (0, Value::U64(value)) => whole = value,
                    (0, Value::U32(lower)) => set_half(&mut whole, 0, lower),
                    (4, Value::U32(upper)) => set_half(&mut whole, 1, upper),
                    _ => {}
                }
                *address = GuestAddress::new(whole);
            }
            _ => {}
        }
    }
}

/// Value of a register write.
#[derive(Clone, Copy)]
enum Value {
    /// Two bytes.
    U16(u16),
    /// Four bytes.
    U32(u32),
    /// Eight bytes, for a complete address.
    U64(u64),
}

impl Value {
    /// Returns the value of `data`, or `None` if no register has this width.
    fn new(data: &[u8]) -> Option<Self> {
        if let Ok(bytes) = data.try_into() {
            return Some(Self::U16(u16::from_le_bytes(bytes)));
        }
        if let Ok(bytes) = data.try_into() {
            return Some(Self::U32(u32::from_le_bytes(bytes)));
        }
        data.try_into()
            .ok()
            .map(|bytes| Self::U64(u64::from_le_bytes(bytes)))
    }
}

/// Returns `vector`, or [`NO_VECTOR`] if the device has no such vector.
fn existing_vector(vector: u16, count: usize) -> u16 {
    if usize::from(vector) < count {
        vector
    } else {
        NO_VECTOR
    }
}

/// Returns the lower half of a value for 0, the upper half for 1, and zero otherwise.
fn half(value: u64, which: u32) -> u32 {
    let [b0, b1, b2, b3, b4, b5, b6, b7] = value.to_le_bytes();
    match which {
        0 => u32::from_le_bytes([b0, b1, b2, b3]),
        1 => u32::from_le_bytes([b4, b5, b6, b7]),
        _ => 0,
    }
}

/// Replaces the lower half of a value for 0, and the upper half for 1.
fn set_half(value: &mut u64, which: u32, half: u32) {
    match which {
        0 => *value = *value & !u64::from(u32::MAX) | u64::from(half),
        1 => *value = *value & u64::from(u32::MAX) | u64::from(half) << 32,
        _ => {}
    }
}
