//! The names of the metrics in the benchmark files that the main page uses.

export const COLD_BOOT = "Cold boot";
export const CREATE = "API: create";
export const FLEET_ANSWER = "VMM start to restored guest answering, 100 at a time: median";
export const FLEET_MEMORY = "Memory of the host for each of 1,000 guests from one snapshot";
export const FLEET_RATE = "1,000 guests from one snapshot, 100 at a time";
export const FORK_ONE = "Fork: command to child running, 512 MiB";
export const FORK_TEN = "Fork: command to 10 children running, 512 MiB";
export const FORK_MEMORY = "Fork: all that the host needs for each of 10 idle children";
export const INCREMENTAL_SNAPSHOT = "Incremental snapshot create, 512 MiB";
export const MIGRATION = "Live migration, 512 MiB";
export const MIGRATION_PAUSE = "Guest pause for a live migration, 512 MiB";
export const OVERHEAD = "Memory overhead per VM";
export const RESTORE = "Restore to running, 512 MiB";
export const RESTORE_ANSWER = "Restore to answering on vsock, 512 MiB";
export const SNAPSHOT = "Snapshot create, 4 GiB";
export const SNAPSHOT_PAUSE = "Guest pause for a snapshot, 512 MiB";
export const CLONES = "50 restored clones of an idle 1 GiB guest: total host memory";
export const API_PAUSE = "API: pause";
export const NETWORK_ROUND_TRIP = "Network: TCP request and response";
export const STARTUP = "VMM startup";
