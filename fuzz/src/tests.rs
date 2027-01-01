//! Tests with the inputs that once found a bug, and with random inputs.

use std::fs;
use std::path::Path;

use crate::reached::take_counts;

/// A target, and the name of its directory.
type Target = (&'static str, fn(&[u8]));

/// All targets.
const TARGETS: &[Target] = &[
    ("api", crate::api),
    ("balloon", crate::balloon),
    ("block", crate::block),
    ("compressed_kernel", crate::compressed_kernel),
    ("content_server", crate::content_server),
    ("debugger", crate::debugger),
    ("dhcp", crate::dhcp),
    ("direct_block", crate::direct_block),
    ("disk_server", crate::disk_server),
    ("entropy", crate::entropy),
    ("file_server", crate::file_server),
    ("guest_agent", crate::guest_agent),
    ("kernel", crate::kernel),
    ("machine_state", crate::machine_state),
    ("memory_hotplug", crate::memory_hotplug),
    ("memory_server", crate::memory_server),
    ("metadata", crate::metadata),
    ("migration", crate::migration),
    ("network", crate::network),
    ("oci_image", crate::oci_image),
    ("overlay", crate::overlay),
    ("packet_filter", crate::packet_filter),
    ("passthrough", crate::passthrough),
    ("pmem", crate::pmem),
    ("qcow2", crate::qcow2),
    ("registers", crate::registers),
    ("registry", crate::registry),
    ("server_starter", crate::server_starter),
    ("shared_directory", crate::shared_directory),
    ("snapshot", crate::snapshot),
    ("spec", crate::spec),
    ("tls_gateway", crate::tls_gateway),
    ("trace", crate::trace),
    ("vhd", crate::vhd),
    ("vhdx", crate::vhdx),
    ("vmdk", crate::vmdk),
    ("vhost_user", crate::vhost_user),
    ("virtqueue", crate::virtqueue),
    ("vsock", crate::vsock),
];

/// Returns deterministic pseudorandom bytes.
fn noise(seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let bytes = std::iter::from_fn(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        Some(state.to_le_bytes())
    });
    bytes.take(64).flatten().collect()
}

#[test]
fn every_target_takes_any_bytes() {
    for (_, target) in TARGETS {
        target(&[]);
        for seed in 0..64 {
            target(&noise(seed));
        }
    }
}

/// The maximum number of generated inputs until a target has reached all of its states. All of
/// these inputs together reach each state several times.
const INPUT_COUNT: u64 = 4000;

/// The states that generated inputs must reach.
const STATES: &[(&str, &[&str])] = &[
    (
        "block",
        &["a change by a valid driver", "a change by any driver"],
    ),
    (
        "direct_block",
        &["a change by a valid driver", "a change by any driver"],
    ),
    (
        "disk_server",
        &[
            "a child with a connection",
            "a failed read",
            "a successful read",
        ],
    ),
    (
        "file_server",
        &["a renamed known file", "content of an open file"],
    ),
    ("kernel", &["a guest with late images", "a loaded guest"]),
    (
        "memory_server",
        &["a complete memory", "a complete memory with restarts"],
    ),
    (
        "network",
        &["a frame to a stream", "a frame to a tap device"],
    ),
    (
        "passthrough",
        &[
            "a reboot with BARs",
            "an access to a register through Kiln",
            "an enabled MSI interrupt",
            "an enabled interrupt over the pin",
            "enabled MSI-X interrupts",
            "registers that the guest accesses directly",
        ],
    ),
    (
        "tls_gateway",
        &["a client with data for the VM", "an intact connection"],
    ),
    ("vsock", &["a connection of the guest", "data of the guest"]),
];

/// Detects a target that no longer tests its library, for example because all of its inputs are
/// refused. The inputs are random. libFuzzer finds better ones, so it reaches each of these states
/// quickly.
#[test]
fn generated_inputs_reach_each_state() {
    for (name, states) in STATES {
        let (_, target) = TARGETS.iter().find(|(other, _)| other == name).unwrap();
        let mut missing = states.to_vec();
        for seed in 0..INPUT_COUNT {
            target(&noise(seed)[..64 << (seed % 4)]);
            let counts = take_counts();
            missing.retain(|state| !counts.contains_key(state));
            if missing.is_empty() {
                break;
            }
        }
        assert!(missing.is_empty(), "{name} never reaches {missing:?}");
    }
}

#[test]
fn bugs_that_were_found_stay_away() {
    let regressions = Path::new(env!("CARGO_MANIFEST_DIR")).join("regressions");
    for (name, target) in TARGETS {
        let Ok(inputs) = fs::read_dir(regressions.join(name)) else {
            // This target has never found a bug, or the tests run without the source tree, as on a
            // lab host.
            continue;
        };
        for input in inputs {
            let path = input.unwrap().path();
            println!("{}", path.display());
            target(&fs::read(path).unwrap());
        }
    }
}
