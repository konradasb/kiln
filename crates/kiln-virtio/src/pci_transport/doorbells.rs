//! Doorbells: the registers with which a driver notifies the device of new chains.
//!
//! The hypervisor converts a doorbell write to an event of the queue, without an exit to the VMM.

use std::sync::Arc;

use kiln_hypervisor::{Doorbell, DoorbellAddress, DoorbellController, DoorbellValue};
use kiln_units::GuestAddress;
use vmm_sys_util::eventfd::EventFd;

use super::register_map::doorbell;

/// The doorbells of a device that are registered with the hypervisor.
#[derive(Debug)]
pub(super) struct Doorbells {
    /// The hypervisor interface for doorbells, if there is one.
    controller: Option<Arc<dyn DoorbellController>>,
    /// Address of the BAR with the registered doorbells, if any.
    bar: Option<u64>,
    /// The registered doorbells and their events.
    placed: Vec<(Doorbell, EventFd)>,
}

impl Doorbells {
    /// Returns an empty set.
    pub(super) fn new(controller: Option<Arc<dyn DoorbellController>>) -> Self {
        Self {
            controller,
            bar: None,
            placed: Vec::new(),
        }
    }

    /// Registers exactly the doorbells of the queues in `served`, in a BAR at address `bar`.
    pub(super) fn place<'event>(
        &mut self,
        bar: Option<u64>,
        served: impl Iterator<Item = (usize, &'event EventFd)>,
    ) {
        let mut served = served.peekable();
        // The set of active queues changes only while the device is stopped.
        let bar = bar.filter(|_| served.peek().is_some());
        if bar == self.bar {
            return;
        }
        self.remove_all();
        self.bar = bar;
        let (Some(bar), Some(controller)) = (bar, &self.controller) else {
            return;
        };
        for (queue, event) in served {
            let address = GuestAddress::new(bar.saturating_add(doorbell(queue)));
            let doorbell = Doorbell {
                address: DoorbellAddress::Memory(address),
                value: DoorbellValue::Any,
            };
            // Without a registered doorbell, the write exits to the VMM and reaches `Inner::ring`,
            // which is slower. A guest can cause this by assigning the same address to two devices.
            match event.try_clone() {
                Ok(event) => match controller.add_doorbell(doorbell, &event) {
                    Ok(()) => self.placed.push((doorbell, event)),
                    Err(error) => {
                        log::debug!("cannot register the doorbell of queue {queue}: {error}");
                    }
                },
                Err(error) => log::debug!("cannot register the doorbell of queue {queue}: {error}"),
            }
        }
    }

    /// Removes all doorbells.
    fn remove_all(&mut self) {
        let Some(controller) = &self.controller else {
            return;
        };
        for (doorbell, event) in self.placed.drain(..) {
            if let Err(error) = controller.remove_doorbell(doorbell, &event) {
                log::error!("cannot remove a doorbell: {error}");
            }
        }
    }
}

impl Drop for Doorbells {
    fn drop(&mut self) {
        self.remove_all();
    }
}
