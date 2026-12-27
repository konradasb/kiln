//! The interrupts of a passed-through function.
//!
//! The function signals an event for each message, and KVM converts the event into an interrupt of
//! the guest. Kiln takes part only when the guest configures the messages. Devices that support
//! posted interrupts deliver them to a running vCPU without the host.

use std::sync::Arc;

use kiln_hypervisor::InterruptMessage;
use kiln_interrupts::{Interrupt, InterruptError, InterruptRouter, InterruptSignal};
use kiln_pci::{Msix, MsixState, Slot};

use crate::configuration::{
    GuestConfiguration, InterruptPlace, MESSAGE_CONTROL, MsiPlace, MsixPlace,
};
use crate::host_function::{HostFunction, InterruptKind};
use crate::pin_interrupt::PinInterrupt;

/// The bit of the MSI control register that enables MSI.
const MSI_ENABLED: u32 = 1 << 0;

/// The bit of the MSI-X control register that enables MSI-X.
const MSIX_ENABLED: u16 = 1 << 15;

/// The interrupts of a function.
#[derive(Debug)]
pub(crate) struct Interrupts {
    /// The messages.
    pub(crate) messages: Messages,
    /// The pin, if the function and the guest have one.
    pub(crate) pin: Option<Arc<PinInterrupt>>,
}

/// The message-signalled interrupts of a function.
#[derive(Debug)]
pub(crate) enum Messages {
    /// The function has no message-signalled interrupts.
    None,
    /// MSI-X.
    Msix {
        /// The table, which the guest accesses.
        table: Msix,
        /// The position of the registers.
        place: MsixPlace,
        /// Whether the function signals its interrupts.
        is_enabled: bool,
    },
    /// MSI with one message.
    Msi {
        /// The interrupt.
        interrupt: Interrupt,
        /// The position of the registers.
        place: MsiPlace,
        /// The function identity that the interrupt controller sees.
        device_id: u32,
        /// Whether the function signals its interrupt.
        is_enabled: bool,
    },
}

impl Interrupts {
    /// Applies the control registers after a write to the configuration space.
    pub(crate) fn update(&mut self, configuration: &GuestConfiguration, host: &dyn HostFunction) {
        // The kernel enables only one type at a time.
        let wanted = self.messages.are_wanted(configuration);
        if let Some(pin) = self.pin.as_ref().filter(|_| wanted) {
            pin.set_messages(true);
        }
        self.messages.update(configuration, host);
        if let Some(pin) = self.pin.as_ref().filter(|_| !wanted) {
            pin.set_messages(false);
        }
    }

    /// Disables all interrupts of the function.
    pub(crate) fn disable(&mut self, host: &dyn HostFunction) {
        if let Some(pin) = &self.pin {
            pin.set_messages(true);
        }
        self.messages.disable(host);
    }
}

impl Messages {
    /// Returns the disabled messages of a function in a slot.
    pub(crate) fn new(
        place: Option<InterruptPlace>,
        router: &Arc<InterruptRouter>,
        slot: Slot,
    ) -> Result<Self, InterruptError> {
        Ok(match place {
            None => Self::None,
            Some(InterruptPlace::Msix(place)) => {
                let table = Msix::new(router, slot, &MsixState::new(place.vectors.into()))?;
                Self::Msix {
                    table,
                    place,
                    is_enabled: false,
                }
            }
            Some(InterruptPlace::Msi(place)) => Self::Msi {
                interrupt: Interrupt::new(router),
                place,
                device_id: slot.requester_id().into(),
                is_enabled: false,
            },
        })
    }

    /// Returns whether the guest has enabled messages.
    fn are_wanted(&self, configuration: &GuestConfiguration) -> bool {
        match self {
            Self::None => false,
            Self::Msix { place, .. } => msix_control(configuration, place) & MSIX_ENABLED != 0,
            Self::Msi { place, .. } => {
                let control = place.capability.saturating_add(MESSAGE_CONTROL);
                configuration.own_word(control) & MSI_ENABLED != 0
            }
        }
    }

    /// Applies the control registers.
    fn update(&mut self, configuration: &GuestConfiguration, host: &dyn HostFunction) {
        let result = match self {
            Self::None => Ok(()),
            Self::Msix {
                table,
                place,
                is_enabled,
            } => {
                let control = msix_control(configuration, place);
                if control == table.control() {
                    return;
                }
                table.set_control(control);
                let signals = || (0..place.vectors).filter_map(|v| table.signal(v.into()));
                let wanted = control & MSIX_ENABLED != 0;
                switch(InterruptKind::Msix, wanted, is_enabled, signals, host)
            }
            Self::Msi {
                interrupt,
                place,
                device_id,
                is_enabled,
            } => {
                let word = |offset| configuration.own_word(place.capability.saturating_add(offset));
                let wanted = word(MESSAGE_CONTROL) & MSI_ENABLED != 0;
                let (high, data) = if place.is_64_bit {
                    (word(8), word(12))
                } else {
                    (0, word(8))
                };
                let message = InterruptMessage {
                    address: u64::from(word(4)) | u64::from(high) << 32,
                    data: data & 0xffff,
                    device_id: *device_id,
                };
                let connected = if wanted {
                    interrupt.connect(message)
                } else {
                    interrupt.disconnect()
                };
                let signals = || std::iter::once(interrupt.signal());
                connected
                    .and_then(|()| switch(InterruptKind::Msi, wanted, is_enabled, signals, host))
            }
        };
        if let Err(error) = result {
            log::error!("cannot change the interrupts of a passed-through device: {error}");
        }
    }

    /// Disables all messages of the function.
    fn disable(&mut self, host: &dyn HostFunction) {
        let (kind, is_enabled) = match self {
            Self::None => return,
            Self::Msix { is_enabled, .. } => (InterruptKind::Msix, is_enabled),
            Self::Msi { is_enabled, .. } => (InterruptKind::Msi, is_enabled),
        };
        if std::mem::take(is_enabled)
            && let Err(error) = host.set_interrupts(kind, &[])
        {
            log::warn!("cannot disable the interrupts of a passed-through device: {error}");
        }
    }
}

/// Returns the control register of MSI-X.
fn msix_control(configuration: &GuestConfiguration, place: &MsixPlace) -> u16 {
    let register = configuration.own_word(place.capability & !0b11);
    // The control register is the upper half.
    u16::try_from(register >> 16).unwrap_or(0)
}

/// Lets the function signal its interrupts, or ends this.
fn switch<S: Iterator<Item = InterruptSignal>>(
    kind: InterruptKind,
    wanted: bool,
    is_enabled: &mut bool,
    signals: impl FnOnce() -> S,
    host: &dyn HostFunction,
) -> Result<(), InterruptError> {
    if wanted == *is_enabled {
        return Ok(());
    }
    let signals: Vec<_> = if wanted {
        signals().collect()
    } else {
        Vec::new()
    };
    InterruptSignal::use_events(&signals)?;
    let events: Vec<_> = signals.iter().filter_map(InterruptSignal::event).collect();
    match host.set_interrupts(kind, &events) {
        Ok(()) => *is_enabled = wanted,
        // The guest notices missing interrupts as timeouts of the device.
        Err(error) => {
            log::error!(
                "the host cannot change the interrupts of a passed-through device: {error}"
            );
        }
    }
    Ok(())
}
