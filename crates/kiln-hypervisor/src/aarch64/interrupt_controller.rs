//! The place of the interrupt controller in the guest address space.

use kiln_units::{ByteSize, GuestAddress};

/// The guest addresses of a `GICv3`. All of them must be multiples of 64 KiB.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct GicAddresses {
    /// The distributor, which routes the shared interrupts.
    pub distributor: GuestAddress,
    /// The redistributors. Each vCPU has one, and they are adjacent.
    pub redistributors: GuestAddress,
    /// The interrupt translation service (ITS), which receives message-signalled interrupts.
    pub translation_service: GuestAddress,
}

impl GicAddresses {
    /// The size of the distributor.
    pub const DISTRIBUTOR_SIZE: ByteSize = ByteSize::from_kib(64);

    /// The size of the redistributor of one vCPU.
    pub const REDISTRIBUTOR_SIZE: ByteSize = ByteSize::from_kib(128);

    /// The size of the ITS.
    pub const TRANSLATION_SERVICE_SIZE: ByteSize = ByteSize::from_kib(128);
}
