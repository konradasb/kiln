//! Level-triggered interrupts, which a device signals until the guest has handled their cause.
//!
//! A level-triggered interrupt has one of three states: idle, signalled, or masked. The device
//! signals the interrupt once and masks it. When the guest reports the end of the interrupt, the
//! interrupt controller asks all devices of the line to unmask it. A device whose cause persists
//! signals the interrupt again.

use std::fmt::Debug;
use std::sync::Arc;

use kiln_hypervisor::InterruptMessage;

use crate::InterruptError;

/// A device with a level-triggered interrupt.
pub trait LevelSource: Debug + Send + Sync {
    /// Sets the message that the device signals, or `None` while the guest masks the line. The
    /// caller holds the lock of the interrupt controller, so this function must not access it.
    fn set_message(&self, message: Option<InterruptMessage>);

    /// Allows the device to signal the interrupt again, after the guest has handled it.
    fn unmask(&self);
}

/// An interrupt controller with level-triggered lines, each of which several devices can share.
pub trait LevelInterruptController: Debug + Send + Sync {
    /// Adds a device to a line. The device remains connected until the last reference to it is
    /// dropped.
    ///
    /// # Errors
    ///
    /// Fails if the line does not exist.
    fn add_source(&self, line: u32, source: &Arc<dyn LevelSource>) -> Result<(), InterruptError>;

    /// Unmasks the devices whose interrupt has this vector, after the guest has handled it.
    fn end_interrupt(&self, vector: u8);
}
