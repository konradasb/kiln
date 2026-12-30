//! The requests of KVM on x86-64.

/// Requests that create and configure a VM and its vCPUs.
pub(in crate::linux::system_calls) const KVM_NEW_MACHINE: &[u32] = &[
    0x0000_ae03, // KVM_CHECK_EXTENSION
    0x0000_ae01, // KVM_CREATE_VM
    0x0000_ae04, // KVM_GET_VCPU_MMAP_SIZE
    0xc004_ae02, // KVM_GET_MSR_INDEX_LIST
    0x4068_aea3, // KVM_ENABLE_CAP
    0x0000_ae47, // KVM_SET_TSS_ADDR
    0x4008_ae48, // KVM_SET_IDENTITY_MAP_ADDR
    0x0000_ae41, // KVM_CREATE_VCPU
    0x0000_aece, // KVM_GET_STATS_FD
    0x4008_ae90, // KVM_SET_CPUID2
    0x0000_aea2, // KVM_SET_TSC_KHZ
    0x0000_aea3, // KVM_GET_TSC_KHZ
    0x4004_ae8b, // KVM_SET_SIGNAL_MASK
];

/// Requests that read and set the clock of a VM, for snapshots.
pub(super) const KVM_VM_STATE: &[u32] = &[
    0x8030_ae7c, // KVM_GET_CLOCK
    0x4030_ae7b, // KVM_SET_CLOCK
];

/// The requests that raise the interrupt of a platform device. There are none, because Kiln
/// emulates the I/O APIC.
pub(super) const KVM_RAISE_PIN: &[u32] = &[];

/// Requests that read or write a part of the vCPU state, for snapshots and restarts. They affect
/// only the guest.
pub(super) const KVM_VCPU_STATE: &[u32] = &[
    0x8004_ae98, // KVM_GET_MP_STATE
    0x4004_ae99, // KVM_SET_MP_STATE
    0x8090_ae81, // KVM_GET_REGS
    0x4090_ae82, // KVM_SET_REGS
    0x8138_ae83, // KVM_GET_SREGS
    0x4138_ae84, // KVM_SET_SREGS
    0x9000_aea4, // KVM_GET_XSAVE
    0x5000_aea5, // KVM_SET_XSAVE
    0x8188_aea6, // KVM_GET_XCRS
    0x4188_aea7, // KVM_SET_XCRS
    0x8080_aea1, // KVM_GET_DEBUGREGS
    0x4080_aea2, // KVM_SET_DEBUGREGS
    0x8400_ae8e, // KVM_GET_LAPIC
    0x4400_ae8f, // KVM_SET_LAPIC
    0xc008_ae88, // KVM_GET_MSRS
    0x4008_ae89, // KVM_SET_MSRS
    0x8040_ae9f, // KVM_GET_VCPU_EVENTS
    0x4040_aea0, // KVM_SET_VCPU_EVENTS
    0xc080_aebe, // KVM_GET_NESTED_STATE
    0x4080_aebf, // KVM_SET_NESTED_STATE
    0x4018_aee1, // KVM_SET_DEVICE_ATTR
    0x4018_aee2, // KVM_GET_DEVICE_ATTR
    0x0000_aead, // KVM_KVMCLOCK_CTRL
    0x4048_ae9b, // KVM_SET_GUEST_DEBUG, for a debugger of the guest
];
