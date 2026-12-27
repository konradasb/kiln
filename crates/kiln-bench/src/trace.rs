//! Traces of host kernel events, through tracefs.

use std::path::{Path, PathBuf};
use std::{fs, io, process};

/// The tracefs directory for trace instances.
const INSTANCES: &str = "/sys/kernel/tracing/instances";

/// The text of the marker that [`KernelTrace::restart`] writes.
const START: &str = "start";

/// A trace instance of the harness, independent of other traces on the host. On drop, its events
/// are disabled and the instance is removed.
pub(crate) struct KernelTrace {
    /// The directory of the instance in tracefs.
    directory: PathBuf,
}

impl KernelTrace {
    /// Starts to record events with names such as `group/event`.
    pub(crate) fn start(events: &[&str]) -> io::Result<Self> {
        let directory = Path::new(INSTANCES).join(format!("kiln-bench-{}", process::id()));
        fs::create_dir(&directory)?;
        let trace = Self { directory };
        // The local clocks of the CPUs can differ, and the events come from several CPUs.
        trace.set("trace_clock", "mono")?;
        // A full buffer discards the newest events instead of the oldest.
        trace.set("options/overwrite", "0")?;
        for event in events {
            trace.set(&format!("events/{event}/enable"), "1")?;
        }
        Ok(trace)
    }

    /// Records only those events of this name that satisfy a condition in the syntax of tracefs, such
    /// as `common_pid != 5`.
    pub(crate) fn filter(&self, event: &str, condition: &str) -> io::Result<()> {
        self.set(&format!("events/{event}/filter"), condition)
    }

    /// Discards all recorded events.
    pub(crate) fn clear(&self) -> io::Result<()> {
        self.set("trace", "")
    }

    /// Returns the recorded events, one per line, oldest first.
    pub(crate) fn read(&self) -> io::Result<String> {
        fs::read_to_string(self.directory.join("trace"))
    }

    /// Discards all recorded events, and writes a marker as the start for
    /// [`seconds_to_first_entry`].
    pub(crate) fn restart(&self) -> io::Result<()> {
        self.clear()?;
        self.set("trace_marker", START)
    }

    /// Writes a value to a file of the instance.
    fn set(&self, file: &str, value: &str) -> io::Result<()> {
        fs::write(self.directory.join(file), value)
    }
}

impl Drop for KernelTrace {
    fn drop(&mut self) {
        // The kernel owns the files in the directory, so only the directory itself can be removed.
        if let Err(error) = fs::remove_dir(&self.directory) {
            eprintln!("cannot remove {}: {error}", self.directory.display());
        }
    }
}

/// Returns the seconds between the `exec` of `program` and the first VM entry of one of its
/// threads, which `is_its_thread` identifies.
pub(crate) fn startup_seconds(
    trace: &str,
    program: &Path,
    is_its_thread: impl Fn(&str) -> bool,
) -> Option<f64> {
    let filename = format!("filename={} ", program.display());
    let mut events = trace.lines().filter_map(Event::parse);
    let started = events
        .find(|event| event.name == "sched_process_exec" && event.details.contains(&filename))?;
    let entered = events.find(|event| event.name == "kvm_entry" && is_its_thread(event.thread))?;
    Some(entered.seconds - started.seconds)
}

/// Returns the seconds from [`KernelTrace::restart`] to the first VM entry of a thread that
/// `is_its_thread` identifies.
pub(crate) fn seconds_to_first_entry(
    trace: &str,
    is_its_thread: impl Fn(&str) -> bool,
) -> Option<f64> {
    let mut events = trace.lines().filter_map(Event::parse);
    let started =
        events.find(|event| event.name == "tracing_mark_write" && event.details == START)?;
    let entered = events.find(|event| event.name == "kvm_entry" && is_its_thread(event.thread))?;
    Some(entered.seconds - started.seconds)
}

/// Returns the seconds between the last return of a source thread from `KVM_RUN` and the first VM
/// entry of a destination thread.
pub(crate) fn pause_seconds(
    trace: &str,
    is_source: impl Fn(&str) -> bool,
    is_destination: impl Fn(&str) -> bool,
) -> Option<f64> {
    let mut last_return = None;
    for event in trace.lines().filter_map(Event::parse) {
        match event.name {
            "kvm_userspace_exit" if is_source(event.thread) => last_return = Some(event.seconds),
            "kvm_entry" if is_destination(event.thread) => {
                return Some(event.seconds - last_return?);
            }
            _ => {}
        }
    }
    None
}

/// Returns the IDs of the threads in a directory such as `/proc/4711/task`.
pub(crate) fn threads_in(tasks: &Path) -> io::Result<Vec<String>> {
    let names = fs::read_dir(tasks)?.map(|entry| Ok(entry?.file_name()));
    names
        .map(|name| name.map(|name| name.to_string_lossy().into_owned()))
        .collect()
}

/// A line of a trace, such as `vcpu0-966146  [002] d..1. 318817.397088: kvm_entry: vcpu 0, rip
/// 0x2bed770`.
#[derive(Debug, PartialEq)]
struct Event<'a> {
    /// The ID of the thread.
    thread: &'a str,
    /// The time of the monotonic clock of the host.
    seconds: f64,
    /// The name of the event.
    name: &'a str,
    /// The details of the event.
    details: &'a str,
}

impl<'a> Event<'a> {
    /// Parses a line, or returns `None` for a comment.
    fn parse(line: &'a str) -> Option<Self> {
        // A thread name can contain any character. The thread ID precedes the CPU, and the rest has
        // a fixed format.
        let (task, rest) = line.split_once(" [")?;
        let (_, thread) = task.trim_end().rsplit_once('-')?;
        let (_, rest) = rest.split_once("] ")?;
        let (_flags, rest) = rest.split_once(' ')?;
        // On a host that booted recently, spaces precede the short time.
        let (seconds, rest) = rest.trim_start().split_once(": ")?;
        let seconds = seconds.parse().ok()?;
        let (name, details) = rest.split_once(": ")?;
        Some(Self {
            thread,
            seconds,
            name,
            details,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRACE: &str = "\
# tracer: nop
#
           vcpu0-41      [001] d..1. 318817.100000: kvm_entry: vcpu 0, rip 0xfff0
 cloud-hyperviso-966139  [002] ..... 318817.370323: sched_process_exec: filename=/usr/bin/taskset pid=966139 old_pid=966139
 cloud-hyperviso-966139  [002] ..... 318817.371008: sched_process_exec: filename=vmms/cloud-hypervisor pid=966139 old_pid=966139
           vcpu0-41      [001] d..1. 318817.380000: kvm_entry: vcpu 0, rip 0xfff0
       fc_vcpu 0-966146  [002] d..1. 318817.397088: kvm_entry: vcpu 0, rip 0x2bed770
       fc_vcpu 0-966146  [002] d..1. 318817.397104: kvm_entry: vcpu 0, rip 0x2bed770
";

    #[test]
    fn startup_is_from_exec_to_the_first_vm_entry() {
        let program = Path::new("vmms/cloud-hypervisor");
        let seconds = startup_seconds(TRACE, program, |thread| thread == "966146").unwrap();
        assert!((seconds - 0.026_080).abs() < 1e-6, "{seconds}");
    }

    #[test]
    fn the_first_vm_entry_is_timed_from_the_marker() {
        let trace = "\
           vcpu0-41      [001] d..1. 10.100000: kvm_entry: vcpu 0, rip 0xfff0
      kiln-bench-40      [000] ..... 10.200000: tracing_mark_write: start
           vcpu0-41      [001] d..1. 10.200500: kvm_entry: vcpu 0, rip 0xfff0
           vcpu0-42      [002] d..1. 10.204000: kvm_entry: vcpu 0, rip 0xfff0
";
        let seconds = seconds_to_first_entry(trace, |thread| thread == "42").unwrap();
        assert!((seconds - 0.004).abs() < 1e-6, "{seconds}");
        assert_eq!(seconds_to_first_entry(TRACE, |_| true), None);
    }

    #[test]
    fn a_pause_ends_with_the_first_entry_at_the_destination() {
        let trace = "\
           vcpu0-41      [001] ..... 10.100000: kvm_userspace_exit: reason KVM_EXIT_MMIO (6)
           vcpu0-41      [001] ..... 10.200000: kvm_userspace_exit: reason restart (4)
           vcpu0-42      [002] d..1. 10.230000: kvm_entry: vcpu 0, rip 0xfff0
           vcpu0-42      [002] d..1. 10.240000: kvm_entry: vcpu 0, rip 0xfff0
";
        let seconds = pause_seconds(trace, |thread| thread == "41", |thread| thread == "42");
        assert!((seconds.unwrap() - 0.03).abs() < 1e-6, "{seconds:?}");
        assert_eq!(pause_seconds(trace, |_| false, |_| true), None);
    }

    #[test]
    fn a_trace_without_both_events_has_no_result() {
        assert_eq!(
            startup_seconds(TRACE, Path::new("vmms/other"), |_| true),
            None
        );
        assert_eq!(
            startup_seconds(TRACE, Path::new("vmms/cloud-hypervisor"), |_| false),
            None
        );
    }

    #[test]
    fn thread_names_can_contain_spaces_and_dashes() {
        let line = "  a-b c-7  [000] ..... 1.500000: kvm_entry: vcpu 0, rip 0x0";
        let event = Event::parse(line).unwrap();
        assert_eq!((event.thread, event.name), ("7", "kvm_entry"));
    }

    #[test]
    fn short_times_are_padded() {
        let line = "           vcpu0-42      [042] d..1.    67.250000: kvm_entry: PC: 0x40210000";
        let event = Event::parse(line).unwrap();
        assert_eq!((event.thread, event.name), ("42", "kvm_entry"));
        assert!((event.seconds - 67.25).abs() < 1e-9);
        assert_eq!(event.details, "PC: 0x40210000");
    }
}
