//! Processor settings of the host: checks of the selected CPUs, and a constant clock rate.
//!
//! A variable clock rate adds noise, and a processor that has just been busy runs slower than a
//! cool one. Firecracker applies the same settings to its own performance tests. Idle states remain
//! as they are, because an operator would leave them on as well.

use std::path::{Path, PathBuf};
use std::{fs, io};

use thiserror::Error;

/// The directory of the CPUs in sysfs.
pub(crate) const PROCESSORS: &str = "/sys/devices/system/cpu";

/// The setting with the governor of each CPU, relative to the directory of the CPU.
const GOVERNOR: &str = "cpufreq/scaling_governor";

/// The settings for all CPUs that make the clock rate constant, with their values. Each driver has
/// only some of them.
const GLOBAL_SETTINGS: [(&str, &str); 3] = [
    ("intel_pstate/no_turbo", "1"),
    ("intel_pstate/min_perf_pct", "100"),
    ("cpufreq/boost", "0"),
];

/// The error of a setting or a check.
#[derive(Debug, Error)]
pub(crate) enum ProcessorError {
    /// A file of sysfs could not be read or written.
    #[error("cannot access {}: {source}", path.display())]
    Access {
        /// The file.
        path: PathBuf,
        /// The cause.
        source: io::Error,
    },
    /// Two selected CPUs are threads of one core, and would slow each other down.
    #[error("CPUs {0} and {1} share a core: select others with --harness-cpus and --vmm-cpus")]
    SharedCore(usize, usize),
    /// Two selected CPUs have different local memory.
    #[error("CPUs {0} and {1} are in different NUMA nodes: select CPUs of one node")]
    DifferentNodes(usize, usize),
}

/// Fails if two of these CPUs share a core, or are in different NUMA nodes. Memory needs no
/// setting, because Linux allocates it in the node of the CPU that uses it first.
pub(crate) fn check_topology(root: &Path, cpus: &[usize]) -> Result<(), ProcessorError> {
    for (position, &one) in cpus.iter().enumerate() {
        for &other in cpus.iter().skip(position + 1) {
            if siblings(root, one)? == siblings(root, other)? {
                return Err(ProcessorError::SharedCore(one, other));
            }
            if node(root, one) != node(root, other) {
                return Err(ProcessorError::DifferentNodes(one, other));
            }
        }
    }
    Ok(())
}

/// Returns the list of the threads on the core of a CPU.
fn siblings(root: &Path, cpu: usize) -> Result<String, ProcessorError> {
    read(&root.join(format!("cpu{cpu}/topology/thread_siblings_list")))
}

/// Returns the NUMA node of a CPU, or `None` on a kernel without support for NUMA.
fn node(root: &Path, cpu: usize) -> Option<String> {
    let entries = fs::read_dir(root.join(format!("cpu{cpu}"))).ok()?;
    entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .find(|name| {
            let number = name.strip_prefix("node").unwrap_or_default();
            !number.is_empty() && number.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// Returns the settings that affect the clock rate of a CPU, for the report.
pub(crate) fn clock_settings(root: &Path, cpu: usize) -> Vec<String> {
    let governor = format!("cpu{cpu}/{GOVERNOR}");
    let global = GLOBAL_SETTINGS.iter().map(|(name, _)| (*name).to_owned());
    [governor]
        .into_iter()
        .chain(global)
        .filter_map(|name| {
            let value = read(&root.join(&name)).ok()?;
            Some(format!("{name}={value}"))
        })
        .collect()
}

/// A constant clock rate of all CPUs. On drop, the previous settings return.
#[derive(Debug, Default)]
pub(crate) struct ConstantClock {
    /// The changed files with their previous values, in the order of the changes.
    previous: Vec<(PathBuf, String)>,
}

impl ConstantClock {
    /// Selects the highest clock rate that a processor can sustain. A processor without these
    /// settings, such as a Graviton, has a constant clock rate already.
    pub(crate) fn start(root: &Path) -> Result<Self, ProcessorError> {
        let mut clock = Self::default();
        for cpu in 0.. {
            let directory = root.join(format!("cpu{cpu}"));
            if !directory.exists() {
                break;
            }
            clock.set(directory.join(GOVERNOR), "performance")?;
        }
        for (name, value) in GLOBAL_SETTINGS {
            clock.set(root.join(name), value)?;
        }
        Ok(clock)
    }

    /// Changes a setting, if the host has it.
    fn set(&mut self, path: PathBuf, value: &str) -> Result<(), ProcessorError> {
        if !path.exists() {
            return Ok(());
        }
        let previous = read(&path)?;
        if previous != value {
            write(&path, value)?;
            self.previous.push((path, previous));
        }
        Ok(())
    }
}

impl Drop for ConstantClock {
    fn drop(&mut self) {
        for (path, value) in self.previous.iter().rev() {
            if let Err(error) = write(path, value) {
                eprintln!("cannot restore a setting: {error}");
            }
        }
    }
}

/// Reads a setting.
fn read(path: &Path) -> Result<String, ProcessorError> {
    let text = fs::read_to_string(path).map_err(|source| ProcessorError::Access {
        path: path.to_owned(),
        source,
    })?;
    Ok(text.trim().to_owned())
}

/// Writes a setting.
fn write(path: &Path, value: &str) -> Result<(), ProcessorError> {
    fs::write(path, value).map_err(|source| ProcessorError::Access {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::{env, process};

    use super::*;

    /// Creates a directory like that of sysfs, with these files.
    fn sysfs(name: &str, files: &[(&str, &str)]) -> PathBuf {
        let root = env::temp_dir().join(format!("kiln-bench-{name}-{}", process::id()));
        for (file, value) in files {
            let path = root.join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, format!("{value}\n")).unwrap();
        }
        root
    }

    #[test]
    fn a_constant_clock_is_temporary() {
        let root = sysfs(
            "clock",
            &[
                ("cpu0/cpufreq/scaling_governor", "powersave"),
                ("cpu1/cpufreq/scaling_governor", "performance"),
                ("intel_pstate/no_turbo", "0"),
            ],
        );
        let before = clock_settings(&root, 0);
        assert_eq!(
            before,
            [
                "cpu0/cpufreq/scaling_governor=powersave",
                "intel_pstate/no_turbo=0"
            ]
        );
        let clock = ConstantClock::start(&root).unwrap();
        assert_eq!(
            clock_settings(&root, 0),
            [
                "cpu0/cpufreq/scaling_governor=performance",
                "intel_pstate/no_turbo=1"
            ]
        );
        assert_eq!(clock.previous.len(), 2);
        drop(clock);
        assert_eq!(clock_settings(&root, 0), before);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_host_without_clock_settings_is_unchanged() {
        let root = sysfs("fixed", &[("cpu0/topology/thread_siblings_list", "0")]);
        let clock = ConstantClock::start(&root).unwrap();
        assert_eq!(clock.previous.len(), 0);
        assert_eq!(clock_settings(&root, 0), Vec::<String>::new());
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_cpus_need_cores_of_their_own_in_one_node() {
        let root = sysfs(
            "topology",
            &[
                ("cpu1/topology/thread_siblings_list", "1,49"),
                ("cpu1/node0/cpulist", "0-3"),
                ("cpu2/topology/thread_siblings_list", "2,50"),
                ("cpu2/node0/cpulist", "0-3"),
                ("cpu49/topology/thread_siblings_list", "1,49"),
                ("cpu49/node0/cpulist", "0-3"),
                ("cpu60/topology/thread_siblings_list", "12,60"),
                ("cpu60/node1/cpulist", "60"),
            ],
        );
        check_topology(&root, &[1, 2]).unwrap();
        let error = check_topology(&root, &[1, 2, 49]).unwrap_err();
        assert!(matches!(error, ProcessorError::SharedCore(1, 49)));
        let error = check_topology(&root, &[2, 60]).unwrap_err();
        assert!(matches!(error, ProcessorError::DifferentNodes(2, 60)));
        let error = check_topology(&root, &[1, 7]).unwrap_err();
        assert!(matches!(error, ProcessorError::Access { .. }));
        fs::remove_dir_all(root).unwrap();
    }
}
