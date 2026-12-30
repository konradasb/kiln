//! Tests of the progress of a snapshot on a terminal.

use std::io::{self, Read};
use std::thread;
use std::time::{Duration, Instant};

use kiln_lab_files::{LimitedReader, end_of, open_terminal};

use crate::user::{COUNT, User};

#[test]
#[ignore = "needs a lab host"]
fn a_slow_snapshot_shows_its_progress() {
    let user = User::new();
    let fill = "busybox mount -t tmpfs -o size=80M t /tmp && \
        busybox dd if=/dev/urandom of=/tmp/file bs=1M count=70 2>/dev/null";
    user.run_script(&["run", "--detach"], "web", &format!("{fill} && {COUNT}"));
    user.wait_for_output("web", "COUNT 3\r\n");
    // The progress of an earlier snapshot is among the past events.
    let earlier = user.directory.join("earlier");
    user.kiln(&["snapshot", "create", "web", earlier.to_str().unwrap()]);

    let (person, programs) = open_terminal().unwrap();
    let (stream, output) = io::pipe().unwrap();
    let mut stream = LimitedReader::new(stream);
    let mut creation = user.command(&["snapshot", "create", "web", "-"]);
    creation.stdout(output).stderr(programs);
    let mut running = creation.spawn().unwrap();
    // The command holds the other ends of the pipe and the terminal.
    drop(creation);
    let started = Instant::now();
    let mut buffer = vec![0; 1 << 20];
    let mut size = 0_u64;
    loop {
        // The first MiB take more than a second, and the rest is fast.
        if started.elapsed() < Duration::from_millis(1500) {
            thread::sleep(Duration::from_millis(100));
        }
        let count = stream.read(&mut buffer).unwrap();
        if count == 0 {
            break;
        }
        size += u64::try_from(count).unwrap();
    }
    assert!(end_of(&mut running).unwrap().success());
    assert!(size > 70 << 20, "{size}");

    // The other side of the terminal is closed, so the read ends with an error.
    let mut shown = Vec::new();
    let _ = LimitedReader::new(person).read_to_end(&mut shown);
    let shown = String::from_utf8(shown).unwrap();
    let (lines, id) = shown.trim_end().rsplit_once('\r').unwrap();
    assert!(lines.contains("% of "), "{shown:?}");
    // The last line is removed before the ID is printed.
    let last = lines.rsplit('\r').next().unwrap();
    assert!(last.trim().is_empty(), "{shown:?}");
    assert_eq!(id.len(), 32, "{shown:?}");
    user.kiln(&["rm", "--force", "web"]);
}
