//! Checks of the host's protection against side channels between VMs, and of guest memory on disks.
//!
//! Kiln cannot provide this protection. `docs/threat-model.md` describes the risks.

use std::fs;
use std::io;
use std::path::Path;

use super::host_files::HostFiles;
use crate::doctor::finding::Finding;

/// The directory of the kernel with one file for each known CPU vulnerability.
const VULNERABILITIES: &str = "sys/devices/system/cpu/vulnerabilities";

/// Returns whether the state of a vulnerability, such as `Mitigation: PTE Inversion; VMX:
/// vulnerable`, lets guests attack the host or other guests.
///
/// Some states consist of several parts. The one about KVM is decisive for guests: `Mitigation:
/// Vulnerable, KVM: Not affected`. SMT has a separate finding.
fn is_open_to_guests(state: &str) -> bool {
    state.replace("SMT vulnerable", "").split(';').any(|part| {
        let about_guests = part.rsplit_once("KVM:").map_or(part, |(_, guests)| guests);
        about_guests.to_ascii_lowercase().contains("vulnerable")
    })
}

impl HostFiles {
    /// Runs all checks.
    pub(super) fn isolation(&self) -> [Finding; 4] {
        [
            self.processor_vulnerabilities(),
            self.core_sharing(),
            self.page_merging(),
            self.swap_space(),
        ]
    }

    /// Checks whether the processor has vulnerabilities without a mitigation.
    fn processor_vulnerabilities(&self) -> Finding {
        /// The part of the host.
        const SUBJECT: &str = "processor";
        match self.unmitigated_vulnerabilities() {
            Ok(names) if names.is_empty() => Finding::good(
                SUBJECT,
                "the kernel reports no vulnerability without a mitigation",
            ),
            Ok(names) => Finding::limited(
                SUBJECT,
                format!("vulnerable to attacks by guests: {}", names.join(", ")),
                format!("update the kernel and the microcode, and see /{VULNERABILITIES}"),
            ),
            Err(error) => Finding::limited(
                SUBJECT,
                format!("cannot read its vulnerabilities from /{VULNERABILITIES}: {error}"),
                "run `kiln doctor` where /sys is readable, such as outside the container",
            ),
        }
    }

    /// Returns the names of the vulnerabilities without a mitigation, in order.
    fn unmitigated_vulnerabilities(&self) -> io::Result<Vec<String>> {
        let mut names = Vec::new();
        for entry in fs::read_dir(self.path(VULNERABILITIES))? {
            let name = entry?.file_name();
            let state = self.read(Path::new(VULNERABILITIES).join(&name))?;
            if is_open_to_guests(&state) {
                names.push(name.to_string_lossy().into_owned());
            }
        }
        names.sort();
        Ok(names)
    }

    /// Checks whether the threads of a core are shared, which enables side channels.
    fn core_sharing(&self) -> Finding {
        /// The file with the state.
        const STATE: &str = "sys/devices/system/cpu/smt/active";
        let detail = match self.read(STATE) {
            Ok(state) if state == "1" => {
                "on: do not run VMs of different tenants on one core, or boot with the kernel \
                 argument nosmt"
                    .to_owned()
            }
            Ok(_) => "off, so two VMs never share a core at the same time".to_owned(),
            Err(error) => format!("unknown: cannot read /{STATE}: {error}"),
        };
        Finding::good("SMT", detail)
    }

    /// Checks whether the kernel merges identical pages, which reveals the memory contents of other
    /// VMs through timing.
    fn page_merging(&self) -> Finding {
        /// The part of the host.
        const SUBJECT: &str = "KSM";
        // A kernel without this file does not merge pages.
        let state = self.read("sys/kernel/mm/ksm/run");
        if state.is_ok_and(|value| value == "1") {
            return Finding::limited(
                SUBJECT,
                "on: a guest can detect the memory contents of programs that use it, through timing",
                "echo 2 | sudo tee /sys/kernel/mm/ksm/run",
            )
            .with_permanent_fix(
                "disable the service that turns KSM on, such as ksmtuned, or add the line \
                 w /sys/kernel/mm/ksm/run - - - - 2 to /etc/tmpfiles.d/kiln.conf",
            );
        }
        Finding::good(
            SUBJECT,
            "off, so the kernel does not merge pages of different VMs",
        )
    }
    /// Checks whether the kernel can write guest memory to a disk. This is only information: the
    /// limit of a control group can exclude VMs from the swap space of the host.
    fn swap_space(&self) -> Finding {
        /// The file with the swap spaces, one per line after the headings.
        const SPACES: &str = "proc/swaps";
        let detail = match self.read(SPACES) {
            Ok(spaces) => {
                let paths = spaces.lines().skip(1);
                let paths = paths.filter_map(|line| line.split_whitespace().next());
                // The kernel keeps such a space in memory, in compressed form.
                let on_disk: Vec<_> = paths
                    .filter(|path| !path.starts_with("/dev/zram"))
                    .collect();
                if on_disk.is_empty() {
                    "none on a disk, so the memory of guests stays in RAM".to_owned()
                } else {
                    format!(
                        "on: the memory of guests, with its secrets, can be written to {}. Set \
                         MemorySwapMax=0 in the unit of each VM",
                        on_disk.join(", ")
                    )
                }
            }
            Err(error) => format!("unknown: cannot read /{SPACES}: {error}"),
        };
        Finding::good("swap", detail)
    }
}
