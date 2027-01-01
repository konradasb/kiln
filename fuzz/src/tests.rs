//! Tests with the inputs that once found a bug, and with random inputs.

use std::fs;
use std::path::Path;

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
