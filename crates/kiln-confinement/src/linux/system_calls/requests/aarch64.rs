//! The requests of KVM on aarch64.

/// Requests that create and configure a VM and its vCPUs.
pub(in crate::linux::system_calls) const KVM_NEW_MACHINE: &[u32] = &[
    0x0000_ae03, // KVM_CHECK_EXTENSION
    0x0000_ae01, // KVM_CREATE_VM
    0x0000_ae04, // KVM_GET_VCPU_MMAP_SIZE
    0x8020_aeaf, // KVM_ARM_PREFERRED_TARGET
    0x4068_aea3, // KVM_ENABLE_CAP
    0xc00c_aee0, // KVM_CREATE_DEVICE
    0x0000_ae41, // KVM_CREATE_VCPU
    0x0000_aece, // KVM_GET_STATS_FD
    0x4004_aec2, // KVM_ARM_VCPU_FINALIZE
    0x8040_aeb6, // KVM_ARM_GET_REG_WRITABLE_MASKS
    0x4004_ae8b, // KVM_SET_SIGNAL_MASK
];

/// Requests that read and set the state of the interrupt controller, for snapshots and restarts.
/// They affect only the guest.
pub(super) const KVM_VM_STATE: &[u32] = &[
    0x4018_aee1, // KVM_SET_DEVICE_ATTR
    0x4018_aee2, // KVM_GET_DEVICE_ATTR
];

/// `KVM_IRQ_LINE`: raises the interrupt of a platform device.
pub(super) const KVM_RAISE_PIN: &[u32] = &[0x4008_ae61];

/// Requests that read or write a part of the vCPU state, for snapshots and restarts. They affect
/// only the guest.
pub(super) const KVM_VCPU_STATE: &[u32] = &[
    0x4020_aeae, // KVM_ARM_VCPU_INIT
    0xc008_aeb0, // KVM_GET_REG_LIST
    0x4010_aeab, // KVM_GET_ONE_REG
    0x4010_aeac, // KVM_SET_ONE_REG
    0x8004_ae98, // KVM_GET_MP_STATE
    0x4004_ae99, // KVM_SET_MP_STATE
    0x8040_ae9f, // KVM_GET_VCPU_EVENTS
    0x4040_aea0, // KVM_SET_VCPU_EVENTS, also for external aborts
    0x4208_ae9b, // KVM_SET_GUEST_DEBUG, for a debugger of the guest
];
