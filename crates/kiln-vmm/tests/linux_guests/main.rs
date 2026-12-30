//! Tests with the Linux guest of the lab.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

mod acpi;
mod allowed_forks;
mod automatic_network;
mod balloon;
mod boot_formats;
mod busy_devices;
mod caches;
mod clocks;
mod confined_vm;
mod console;
mod copied_overlays;
mod deadlines;
mod debugging;
mod direct_io;
mod discarded_sectors;
mod disk;
mod dumps;
// Kiln supports firmware only on x86-64.
#[cfg(target_arch = "x86_64")]
mod firmware;
mod forked_disks;
mod forked_networks;
mod forks;
mod growing_memory;
mod host_devices;
mod hotplug;
mod huge_pages;
#[cfg(target_arch = "x86_64")]
mod hyper_v;
mod identity;
mod incremental;
mod interrupted_migration;
mod invalid_states;
mod large_requests;
mod lazy_restore;
mod lifecycle;
mod live_copies;
mod machine;
mod memory_server;
mod metadata;
mod migration;
mod multiqueue_network;
mod network;
mod network_block_device;
mod network_namespace;
// Kiln supports nested virtualization only on x86-64.
#[cfg(target_arch = "x86_64")]
mod nested_virtualization;
mod open_flushes;
mod overlays;
mod own_process;
mod panic_snapshots;
mod panics;
mod passed_files;
mod passed_snapshots;
mod pci;
mod pmem;
mod pmem_hotplug;
mod processor_hotplug;
mod processors;
mod qcow2_images;
mod rate_limits;
mod reach;
mod reclaim;
mod refusals;
// All releases with a snapshot format support only x86-64.
#[cfg(target_arch = "x86_64")]
mod released_snapshots;
mod resized_disks;
mod resized_migration;
mod restarted_memory_server;
mod restore;
mod running_snapshots;
mod saved_disks;
mod scratch_file;
mod served_disk_hotplug;
mod served_disks;
mod served_layers;
mod several_queues;
mod shares;
mod snapshots;
mod streams;
mod synchronous_disks;
mod userspace_network;
mod vhost_network;
mod vhost_user;
mod vhost_user_hotplug;
mod vhost_user_log;
mod vhost_user_memory;
mod vhost_user_state;
mod vsock;
mod working_sets;
