//! Queries about processes in the file system `/proc`.

use std::os::unix::fs::MetadataExt;
use std::path::Path;
use std::{fs, io};

use rustix::process::Pid;

/// The file with the random ID of the current boot.
const BOOT_ID: &str = "/proc/sys/kernel/random/boot_id";

/// The position of the start time among the fields of `/proc/PID/stat` after the name of the
/// program.
const START_TIME: usize = 19;

/// The states of a process that has ended, but whose parent has not read its exit code yet.
const ENDED: [&str; 2] = ["Z", "X"];

/// Returns the ID of the current boot.
pub(super) fn boot_id() -> io::Result<String> {
    Ok(fs::read_to_string(BOOT_ID)?.trim_end().to_owned())
}

/// Returns the time between the boot and the start of a running process, in clock ticks.
pub(super) fn start_time(id: u32) -> io::Result<u64> {
    let status = fs::read_to_string(format!("/proc/{id}/stat"))?;
    Ok(start_time_in(&status).ok_or(io::ErrorKind::NotFound)?)
}

/// Returns whether a file is the standard input of a process. Returns false if the user may not
/// examine the process.
pub(crate) fn has_as_input(process: Pid, file: &Path) -> bool {
    let input = format!("/proc/{}/fd/0", process.as_raw_nonzero());
    let [input, file] = [Path::new(&input), file].map(fs::metadata);
    let identity = |file: &fs::Metadata| (file.dev(), file.ino());
    input.is_ok_and(|input| file.is_ok_and(|file| identity(&input) == identity(&file)))
}

/// Returns the start time in the text of `/proc/PID/stat`, or `None` if the process has ended.
fn start_time_in(status: &str) -> Option<u64> {
    // The name is in parentheses, and can itself contain spaces and parentheses.
    let (_, fields) = status.rsplit_once(')')?;
    let mut fields = fields.split_whitespace();
    if ENDED.contains(&fields.clone().next()?) {
        return None;
    }
    fields.nth(START_TIME)?.parse().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_start_time_follows_the_name_of_the_program() {
        let status = |state: &str| {
            format!("7 (a) b) {state} 1 7 7 0 -1 4 0 0 0 0 0 0 0 0 20 0 1 0 4711 99 9\n")
        };
        assert_eq!(start_time_in(&status("S")), Some(4711));
        assert_eq!(start_time_in(&status("Z")), None);
        assert_eq!(start_time_in("7 (a) S 1"), None);
        assert_eq!(start_time_in(""), None);
    }
}
