//! Tests with the Linux guest of the lab.
//!
//! On macOS, only the modules run whose tests need no snapshots, networks or other features of
//! Linux. A process can have only one VM there, so they need `--test-threads=1`.
#![cfg(any(target_os = "linux", all(target_os = "macos", target_arch = "aarch64")))]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod acpi;
#[cfg(target_os = "linux")]
mod allowed_forks;
#[cfg(target_os = "linux")]
mod automatic_network;
#[cfg(target_os = "linux")]
mod balloon;
#[cfg(target_os = "linux")]
mod boot_formats;
#[cfg(target_os = "linux")]
mod busy_devices;
#[cfg(target_os = "linux")]
mod caches;
#[cfg(target_os = "linux")]
mod clocks;
#[cfg(target_os = "linux")]
mod confined_vm;
mod console;
#[cfg(target_os = "linux")]
mod copied_overlays;
#[cfg(target_os = "linux")]
mod deadlines;
#[cfg(target_os = "linux")]
mod debugging;
#[cfg(target_os = "linux")]
mod direct_io;
mod discarded_sectors;
#[cfg(target_os = "linux")]
mod disk;
#[cfg(target_os = "linux")]
mod dumps;
#[cfg(target_os = "linux")]
mod exhausted_files;
// Kiln supports firmware only on x86-64.
#[cfg(target_arch = "x86_64")]
#[cfg(target_os = "linux")]
mod firmware;
#[cfg(target_os = "linux")]
mod forked_disks;
#[cfg(target_os = "linux")]
mod forked_networks;
#[cfg(target_os = "linux")]
mod forks;
#[cfg(target_os = "linux")]
mod full_storage;
#[cfg(target_os = "linux")]
mod growing_memory;
#[cfg(target_os = "linux")]
mod handover;
#[cfg(target_os = "linux")]
mod host_devices;
#[cfg(target_os = "linux")]
mod host_networks;
#[cfg(target_os = "linux")]
mod hotplug;
#[cfg(target_os = "linux")]
mod huge_pages;
#[cfg(target_arch = "x86_64")]
#[cfg(target_os = "linux")]
mod hyper_v;
#[cfg(target_os = "linux")]
mod identity;
#[cfg(target_os = "linux")]
mod incremental;
#[cfg(target_os = "linux")]
mod interrupted_migration;
#[cfg(target_os = "linux")]
mod invalid_states;
mod large_requests;
#[cfg(target_os = "linux")]
mod lazy_restore;
mod lifecycle;
#[cfg(target_os = "linux")]
mod live_copies;
mod log_output;
#[cfg(target_os = "linux")]
mod lost_writes;
mod machine;
#[cfg(target_os = "linux")]
mod memory_server;
#[cfg(target_os = "linux")]
mod metadata;
#[cfg(target_os = "linux")]
mod migration;
#[cfg(target_os = "linux")]
mod multiqueue_network;
#[cfg(target_os = "linux")]
mod network;
#[cfg(target_os = "linux")]
mod network_block_device;
#[cfg(target_os = "linux")]
mod network_namespace;
// Kiln supports nested virtualization only on x86-64.
#[cfg(target_arch = "x86_64")]
#[cfg(target_os = "linux")]
mod nested_virtualization;
#[cfg(target_os = "linux")]
mod open_flushes;
#[cfg(target_os = "linux")]
mod overlays;
#[cfg(target_os = "linux")]
mod own_process;
#[cfg(target_os = "linux")]
mod panic_snapshots;
#[cfg(target_os = "linux")]
mod panics;
#[cfg(target_os = "linux")]
mod passed_files;
#[cfg(target_os = "linux")]
mod passed_snapshots;
mod pci;
#[cfg(target_os = "linux")]
mod pmem;
#[cfg(target_os = "linux")]
mod pmem_hotplug;
#[cfg(target_os = "linux")]
mod processor_hotplug;
#[cfg(target_os = "linux")]
mod processors;
#[cfg(target_os = "linux")]
mod qcow2_images;
#[cfg(target_os = "linux")]
mod rate_limits;
#[cfg(target_os = "linux")]
mod reach;
#[cfg(target_os = "linux")]
mod reclaim;
#[cfg(target_os = "linux")]
mod refusals;
// All releases with a snapshot format support only x86-64.
#[cfg(target_arch = "x86_64")]
#[cfg(target_os = "linux")]
mod released_snapshots;
#[cfg(target_os = "linux")]
mod resized_disks;
#[cfg(target_os = "linux")]
mod resized_migration;
#[cfg(target_os = "linux")]
mod restarted_memory_server;
#[cfg(target_os = "linux")]
mod restore;
#[cfg(target_os = "linux")]
mod running_snapshots;
#[cfg(target_os = "linux")]
mod saved_disks;
mod scratch_file;
#[cfg(target_os = "linux")]
mod served_disk_hotplug;
#[cfg(target_os = "linux")]
mod served_disks;
#[cfg(target_os = "linux")]
mod served_layers;
#[cfg(target_os = "linux")]
mod several_queues;
#[cfg(target_os = "linux")]
mod shares;
#[cfg(target_os = "linux")]
mod snapshots;
#[cfg(target_os = "linux")]
mod streams;
#[cfg(target_os = "linux")]
mod synchronous_disks;
#[cfg(target_os = "linux")]
mod userspace_network;
#[cfg(target_os = "linux")]
mod vhost_network;
#[cfg(target_os = "linux")]
mod vhost_user;
#[cfg(target_os = "linux")]
mod vhost_user_hotplug;
#[cfg(target_os = "linux")]
mod vhost_user_log;
#[cfg(target_os = "linux")]
mod vhost_user_memory;
#[cfg(target_os = "linux")]
mod vhost_user_state;
mod vsock;
#[cfg(target_os = "linux")]
mod working_sets;
