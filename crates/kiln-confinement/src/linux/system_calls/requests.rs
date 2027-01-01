//! The `ioctl` requests of each kind of thread.
//!
//! The number of a request contains the size of its structure, which differs between architectures
//! for some requests of KVM.

#[cfg(target_arch = "aarch64")]
mod aarch64;
mod passthrough;
#[cfg(target_arch = "x86_64")]
mod x86_64;

use crate::ThreadKind;

#[cfg(target_arch = "aarch64")]
use aarch64 as architecture;
#[cfg(target_arch = "x86_64")]
use x86_64 as architecture;

/// Requests that create and configure a VM and its vCPUs.
pub(super) use architecture::KVM_NEW_MACHINE;
/// Requests that open and configure a PCI device of the host.
pub(super) use passthrough::SETUP as HOST_DEVICE_SETUP;

/// `KVM_RUN`: runs a vCPU.
const KVM_RUN: u32 = 0xae80;

/// `KVM_IOEVENTFD`: signals an event when the guest writes to a doorbell.
const KVM_IOEVENTFD: u32 = 0x4040_ae79;

/// `KVM_SIGNAL_MSI`: interrupts the guest with a message.
const KVM_SIGNAL_MSI: u32 = 0x4020_aea5;

/// `KVM_IRQFD`: interrupts the guest when an event is signalled.
const KVM_IRQFD: u32 = 0x4020_ae76;

/// `KVM_SET_USER_MEMORY_REGION`: changes the memory of the guest. Some device registers are memory
/// that the guest can read, and that moves with the device.
const KVM_SET_USER_MEMORY_REGION: u32 = 0x4020_ae46;

/// `KVM_GET_DIRTY_LOG`: returns the pages that the guest has written since the previous request.
const KVM_GET_DIRTY_LOG: u32 = 0x4010_ae42;

/// `KVM_SET_GSI_ROUTING`: sets the interrupt routes.
const KVM_SET_GSI_ROUTING: u32 = 0x4008_ae6a;

/// `UFFDIO_MOVE`: moves pages into a range with waiting threads.
const USERFAULTFD_MOVE: u32 = 0xc028_aa05;

/// `PAGEMAP_SCAN`: finds the resident pages of a process.
const PAGE_TABLE_SCAN: u32 = 0xc060_6610;

/// `UFFDIO_ZEROPAGE`: provides zero pages.
const USERFAULTFD_ZEROPAGE: u32 = 0xc020_aa04;

/// `UFFDIO_UNREGISTER`: stops the handling of page faults in a range. Missing pages are then zero.
const USERFAULTFD_UNREGISTER: u32 = 0x8010_aa01;

/// `TUNSETOFFLOAD`: sets the offloads of a tap device.
const TUN_SET_OFFLOAD: u32 = 0x4004_54d0;

/// `TUNSETQUEUE`: attaches a queue to a tap device, or detaches it.
const TUN_SET_QUEUE: u32 = 0x4004_54d9;

/// `VHOST_NET_SET_BACKEND`: attaches a queue of vhost-net to a tap device, or detaches it.
const VHOST_SET_BACKEND: u32 = 0x4008_af30;

/// `VHOST_GET_VRING_BASE`: reads the position of a queue of vhost-net.
const VHOST_GET_POSITION: u32 = 0xc008_af12;

/// The other requests that pass a queue pair to vhost-net.
const VHOST_START: &[u32] = &[
    0x4008_af00, // `VHOST_SET_FEATURES`
    0x4008_af03, // `VHOST_SET_MEM_TABLE`
    0x4008_af10, // `VHOST_SET_VRING_NUM`
    0x4028_af11, // `VHOST_SET_VRING_ADDR`
    0x4008_af12, // `VHOST_SET_VRING_BASE`
    0x4008_af20, // `VHOST_SET_VRING_KICK`
    0x4008_af21, // `VHOST_SET_VRING_CALL`
    0x4008_af22, // `VHOST_SET_VRING_ERR`
];

/// The requests that connect a process to vhost-net, with a file that a client has opened.
pub(super) const VHOST_CONNECT: &[u32] = &[
    0xaf01,      // `VHOST_SET_OWNER`
    0x8008_af00, // `VHOST_GET_FEATURES`
    0x4008_af23, // `VHOST_SET_VRING_BUSYLOOP_TIMEOUT`
];

/// `TCSETS2`: sets the modes of a terminal.
const SET_TERMINAL: u32 = 0x402c_542b;

/// `TCSETS`: the same request, as issued by musl.
const SET_TERMINAL_BEFORE: u32 = 0x5402;

/// `FIONBIO`: sets the non-blocking mode of a file.
const SET_NON_BLOCKING: u32 = 0x5421;

/// `SECCOMP_IOCTL_NOTIF_RECV`: receives a trapped system call.
const TRAP_RECEIVE: u32 = 0xc050_2100;

/// `SECCOMP_IOCTL_NOTIF_SEND`: answers a trapped system call.
const TRAP_ANSWER: u32 = 0xc018_2101;

/// `SECCOMP_IOCTL_NOTIF_ID_VALID`: checks that the thread of a trapped system call still waits.
const TRAP_CHECK: u32 = 0x4008_2102;

/// `SECCOMP_IOCTL_NOTIF_ADDFD`: gives a file to the thread of a trapped system call.
const TRAP_ADD_FILE: u32 = 0x4018_2103;

/// Returns the requests of a kind of thread.
pub(super) fn of(kind: ThreadKind) -> Vec<u32> {
    match kind {
        ThreadKind::Vcpu | ThreadKind::PassthroughVcpu => {
            // The filter compares the requests in this order. `KVM_RUN` is by far the most
            // frequent.
            let device_requests = [
                KVM_RUN,
                KVM_SIGNAL_MSI,
                KVM_IOEVENTFD,
                KVM_IRQFD,
                KVM_SET_GSI_ROUTING,
                KVM_SET_USER_MEMORY_REGION,
                TUN_SET_OFFLOAD,
                TUN_SET_QUEUE,
            ];
            let mut requests = [
                &device_requests,
                architecture::KVM_RAISE_PIN,
                architecture::KVM_VCPU_STATE,
            ]
            .concat();
            if kind == ThreadKind::PassthroughVcpu {
                requests.push(passthrough::SET_INTERRUPTS);
                // For the access of the devices to the registers of each other.
                requests.extend(passthrough::MEMORY);
            }
            requests
        }
        ThreadKind::Worker | ThreadKind::DeviceClient => {
            let requests = [
                // The most frequent request.
                KVM_SIGNAL_MSI,
                SET_NON_BLOCKING,
                // For memory hotplug.
                KVM_SET_USER_MEMORY_REGION,
                // For commands of a network driver.
                TUN_SET_QUEUE,
                VHOST_SET_BACKEND,
                VHOST_GET_POSITION,
            ];
            [
                &requests,
                architecture::KVM_RAISE_PIN,
                VHOST_START,
                // For memory hotplug in a VM with a PCI device of the host.
                passthrough::MEMORY,
            ]
            .concat()
        }
        ThreadKind::Loader => vec![USERFAULTFD_MOVE, PAGE_TABLE_SCAN, SET_NON_BLOCKING],
        ThreadKind::Pager => vec![
            USERFAULTFD_MOVE,
            USERFAULTFD_ZEROPAGE,
            USERFAULTFD_UNREGISTER,
        ],
        ThreadKind::RingServer => vec![TRAP_CHECK, TRAP_RECEIVE, TRAP_ADD_FILE, TRAP_ANSWER],
        ThreadKind::Gateway | ThreadKind::ImageDownloader => vec![SET_NON_BLOCKING],
        ThreadKind::FileServer
        | ThreadKind::ForkingFileServer
        | ThreadKind::FileServerStarter
        | ThreadKind::TraceExporter
        | ThreadKind::ImageConverter => Vec::new(),
        ThreadKind::Control | ThreadKind::HotplugControl | ThreadKind::ForkingControl => {
            let requests = [
                KVM_GET_DIRTY_LOG,
                KVM_SIGNAL_MSI,
                KVM_IOEVENTFD,
                KVM_IRQFD,
                KVM_SET_GSI_ROUTING,
                KVM_SET_USER_MEMORY_REGION,
                TUN_SET_OFFLOAD,
                TUN_SET_QUEUE,
                VHOST_SET_BACKEND,
                VHOST_GET_POSITION,
                SET_NON_BLOCKING,
                SET_TERMINAL,
                SET_TERMINAL_BEFORE,
                // For a reboot and for the end of the VM.
                passthrough::SET_INTERRUPTS,
                passthrough::RESET,
                passthrough::FEATURE,
            ];
            [
                architecture::KVM_VM_STATE,
                architecture::KVM_RAISE_PIN,
                &requests,
                passthrough::MEMORY,
            ]
            .concat()
        }
    }
}
