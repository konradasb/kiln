//! Tests of the console with pipes and files, without a guest.

#[cfg(target_os = "linux")]
mod signals;

use std::io::{PipeReader, PipeWriter, Write, pipe};
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};
use std::{env, fs, iter, process, thread};

use kiln_bus::BusDevice;
use kiln_devices::{InterruptLine, SerialState};
use kiln_event_loop::{RunningTask, Worker};
use kiln_rate_limit::{Rate, RateLimit};
use kiln_units::ByteSize;
use rustix::fs::{OFlags, fcntl_getfl};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};

use super::*;
use crate::events::{MachineEvents, machine_events};

/// The time limit for operations that should complete immediately.
const DEADLINE: Duration = Duration::from_secs(5);

/// The offset of the line status register. Its lowest bit indicates that a byte is available.
const LINE_STATUS: u64 = 5;

#[derive(Debug)]
struct NoInterrupt;

impl InterruptLine for NoInterrupt {
    fn raise(&self) {}
}

/// A serial port with a console. The test acts as the guest.
struct Port {
    serial: Arc<Serial>,
    events: MachineEvents,
    guest: Arc<GuestSide>,
    // The task must be dropped before its worker.
    task: RunningTask<()>,
    _worker: Worker,
}

impl Port {
    fn new(input: Option<File>, output: File, end_key: Option<u8>) -> Self {
        Self::with_output(input, ConsoleOutput::file(output, None).unwrap(), end_key)
    }

    fn with_output(input: Option<File>, output: ConsoleOutput, end_key: Option<u8>) -> Self {
        Self::limited(input, output, end_key, RateLimits::default())
    }

    fn limited(
        input: Option<File>,
        output: ConsoleOutput,
        end_key: Option<u8>,
        limits: RateLimits,
    ) -> Self {
        let files = ConsoleFiles {
            input,
            output,
            end_key,
            written: None,
        };
        let (sender, events) = machine_events().unwrap();
        let guest = Arc::new(GuestSide::new().unwrap());
        let peer = Box::new(ConsolePeer(Arc::clone(&guest)));
        let serial = Serial::new(SerialState::default(), peer, Box::new(NoInterrupt));
        let serial = Arc::new(serial);
        let worker = Worker::start("test").unwrap();
        let (port, side) = (Arc::clone(&serial), Arc::clone(&guest));
        let task =
            worker.run(|sources| ConsoleTask::new(port, side, files, limits, sender, sources));
        Self {
            serial,
            events,
            guest,
            task: task.unwrap(),
            _worker: worker,
        }
    }

    /// Attaches a client that has already sent input.
    fn try_attach(&self, input: &[u8]) -> Result<UnixStream, AttachError> {
        let (stream, client) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        client.set_read_timeout(Some(DEADLINE)).unwrap();
        self.guest.attach(ConsoleClient {
            stream,
            greeting: b"welcome ".to_vec(),
            input: input.to_vec(),
        })?;
        Ok(client)
    }

    /// Attaches a client, and waits until the console has admitted it.
    fn attach(&self) -> UnixStream {
        let mut client = self.try_attach(b"").unwrap();
        assert_eq!(read_text(&mut client, 8), "welcome ");
        client
    }

    fn print(&self, text: &[u8]) {
        for byte in text {
            self.serial.write(0, &[*byte]);
        }
    }

    /// Reads this many bytes like a guest, and waits for each. This can be slow on a busy host.
    fn read(&self, count: usize) -> Vec<u8> {
        let register = |offset| {
            let mut byte = [0xff];
            self.serial.read(offset, &mut byte);
            byte[0]
        };
        let mut deadline = Instant::now() + DEADLINE;
        let mut bytes = Vec::new();
        while bytes.len() < count {
            if register(LINE_STATUS) & 1 != 0 {
                bytes.push(register(0));
                deadline = Instant::now() + DEADLINE;
            } else {
                assert!(Instant::now() < deadline, "only {} bytes came", bytes.len());
                thread::yield_now();
            }
        }
        bytes
    }

    /// Stops the console after it has written all output.
    fn end(self) {
        // The task has no result, so this only shows that it has ended.
        self.task.stop().recv_timeout(DEADLINE).unwrap();
    }
}

fn read_text(client: &mut UnixStream, count: usize) -> String {
    let mut bytes = vec![0; count];
    client.read_exact(&mut bytes).unwrap();
    String::from_utf8(bytes).unwrap()
}

fn null() -> File {
    File::create("/dev/null").unwrap()
}

fn reader(end: PipeReader) -> File {
    File::from(OwnedFd::from(end))
}

fn writer(end: PipeWriter) -> File {
    File::from(OwnedFd::from(end))
}

fn numbers(count: usize) -> Vec<u8> {
    (0..=250).cycle().take(count).collect()
}

#[test]
fn all_output_is_written_before_the_end() {
    let (mut printed, output) = pipe().unwrap();
    let port = Port::new(None, writer(output), None);
    port.print(b"first");
    let mut first = [0; 5];
    printed.read_exact(&mut first).unwrap();
    assert_eq!(&first, b"first");
    port.print(b"last");
    port.end();
    let mut rest = Vec::new();
    printed.read_to_end(&mut rest).unwrap();
    assert_eq!(rest, b"last");
}

#[test]
fn a_slow_guest_receives_all_input() {
    let (input, mut keyboard) = pipe().unwrap();
    let port = Port::new(
        Some(reader(input)),
        File::create("/dev/null").unwrap(),
        None,
    );
    let sent = numbers(20_000);
    let expected = sent.clone();
    let typing = thread::spawn(move || keyboard.write_all(&sent).unwrap());
    assert!(port.read(expected.len()) == expected);
    typing.join().unwrap();
    port.end();
}

#[test]
fn input_can_be_a_file() {
    let path = env::temp_dir().join(format!("kiln-console-{}", process::id()));
    let expected = numbers(10_000);
    fs::write(&path, &expected).unwrap();
    let input = File::open(&path).unwrap();
    fs::remove_file(&path).unwrap();
    let port = Port::new(Some(input), File::create("/dev/null").unwrap(), None);
    assert!(port.read(expected.len()) == expected);
    port.end();
}

#[test]
fn input_can_be_a_device_that_cannot_be_monitored() {
    let port = Port::new(Some(null()), null(), None);
    port.end();
    let port = Port::new(Some(File::open("/dev/zero").unwrap()), null(), None);
    assert_eq!(port.read(1000), vec![0; 1000]);
    port.end();
}

#[test]
fn the_end_key_works_even_if_the_guest_does_not_read() {
    let (input, mut keyboard) = pipe().unwrap();
    let output = File::create("/dev/null").unwrap();
    let port = Port::new(Some(reader(input)), output, Some(0x1d));
    keyboard.write_all(&vec![b'x'; 3 * INPUT_CAPACITY]).unwrap();
    assert!(port.events.wait(Duration::from_millis(20)).is_none());
    keyboard.write_all(&[0x1d]).unwrap();
    let event = port.events.wait(DEADLINE);
    assert!(matches!(event, Some(MachineEvent::EndKey)), "{event:?}");
    port.end();
}

#[test]
fn a_guest_never_waits_for_the_console() {
    // Nobody reads from this pipe, whose capacity is much smaller.
    let (printed, output) = pipe().unwrap();
    let port = Port::new(None, writer(output), None);
    let started = Instant::now();
    port.print(&vec![b'x'; 2 * OUTPUT_CAPACITY]);
    assert!(started.elapsed() < DEADLINE);
    let ending = port.task.stop();
    let result = ending.recv_timeout(Duration::from_millis(20));
    assert_eq!(result, Err(RecvTimeoutError::Timeout));
    // The pipe has no reader any more, so the rest is dropped.
    drop(printed);
    ending.recv_timeout(DEADLINE).unwrap();
}

#[test]
fn the_next_guest_can_start_while_the_output_is_not_read() {
    let (mut printed, output) = pipe().unwrap();
    let port = Port::new(None, writer(output), None);
    let size = OUTPUT_CAPACITY / 2;
    port.print(&vec![b'x'; size]);
    // More guests than one stop and start without an effect on each other.
    for name in [b"second", b"third."] {
        let is_done = port.guest.rest().recv_timeout(Duration::from_millis(20));
        assert_eq!(is_done, Err(RecvTimeoutError::Timeout));
        port.guest.work();
        port.print(name);
    }
    let mut seen = vec![0; size + 12];
    printed.read_exact(&mut seen).unwrap();
    assert!(seen[..size].iter().all(|byte| *byte == b'x'));
    assert_eq!(&seen[size..], b"secondthird.");
    // The task also works for the last guest.
    let mut client = port.attach();
    port.print(b"end");
    assert_eq!(read_text(&mut client, 3), "end");
    port.guest.rest().recv_timeout(DEADLINE).unwrap();
    // Clients detach when the guest stops.
    assert_eq!(client.read(&mut [0; 1]).unwrap(), 0);
    port.end();
}

#[test]
fn the_next_guest_does_not_receive_the_input_of_the_previous_one() {
    let port = Port::new(None, null(), None);
    let _first = port.try_attach(&[b'x'; 1000]).unwrap();
    assert_eq!(port.read(1), b"x");
    port.guest.rest().recv_timeout(DEADLINE).unwrap();
    port.guest.work();
    let _second = port.try_attach(b"y").unwrap();
    // Without a reset, the serial port still holds up to 16 bytes.
    let late = (0..1000).position(|_| port.read(1) == b"y").unwrap();
    assert!(late <= 16, "{late} bytes are from the previous client");
    port.end();
}

#[test]
fn clients_share_the_console_and_can_detach() {
    let port = Port::new(None, null(), None);
    let mut first = port.try_attach(b"early").unwrap();
    assert_eq!(port.read(5), b"early");
    assert!(read_text(&mut first, 8).ends_with("welcome "));
    let mut second = port.attach();
    port.print(b"both");
    assert_eq!(read_text(&mut second, 4), "both");
    second.write_all(b"typed").unwrap();
    assert_eq!(port.read(5), b"typed");
    drop(second);
    port.print(b" one");
    assert_eq!(read_text(&mut first, 8), "both one");
    // The last output arrives before the end.
    port.print(b" last");
    port.end();
    let mut rest = String::new();
    first.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, " last");
}

#[test]
fn a_guest_receives_all_input_of_a_client() {
    let port = Port::new(None, null(), None);
    let mut client = port.attach();
    let sent = numbers(50_000);
    let expected = sent.clone();
    let typing = thread::spawn(move || {
        client.write_all(&sent).unwrap();
        client
    });
    assert!(port.read(expected.len()) == expected);
    typing.join().unwrap();
    port.end();
}

#[test]
fn a_client_that_does_not_read_loses_the_oldest_output_only() {
    let port = Port::new(None, null(), None);
    let mut slow = port.attach();
    let mut quick = port.attach();
    let line = [b'x'; 1000];
    for _ in 0..2000 {
        port.print(&line);
        // The exchange of one byte shows that the console has processed all output.
        read_text(&mut quick, line.len());
    }
    port.print(b"end");
    assert_eq!(read_text(&mut quick, 3), "end");
    let ending = port.task.stop();
    let mut seen = String::new();
    slow.read_to_string(&mut seen).unwrap();
    ending.recv_timeout(DEADLINE).unwrap();
    assert!(
        seen.contains(" bytes of output were dropped]\r\nx"),
        "{}",
        seen.len()
    );
    assert!(seen.ends_with("xend"));
    // Every loss is reported.
    let notes = seen.split("[kiln: ").skip(1);
    let lost: usize = notes
        .map(|note| note.split(' ').next().unwrap().parse::<usize>().unwrap())
        .sum();
    let there = seen.bytes().filter(|byte| *byte == b'x').count();
    assert_eq!(there + lost, 2000 * line.len());
}

#[test]
fn a_blocked_client_does_not_delay_the_end_of_the_console() {
    let port = Port::new(None, null(), None);
    let _client = port.attach();
    port.print(&vec![b'x'; OUTPUT_CAPACITY]);
    let started = Instant::now();
    port.end();
    assert!(started.elapsed() < 2 * LAST_OUTPUT_DEADLINE);
}

#[test]
fn a_client_can_attach_after_another_has_detached() {
    let port = Port::new(None, null(), None);
    let mut clients: Vec<_> = iter::from_fn(|| port.try_attach(b"").ok()).collect();
    assert_eq!(clients.len(), 16);
    assert_eq!(
        port.try_attach(b"").unwrap_err(),
        AttachError::TooManyClients
    );
    // The input fills all buffers, and the guest does not read it.
    let mut last = clients.pop().unwrap();
    last.set_nonblocking(true).unwrap();
    while last.write(&[b'x'; 4096]).is_ok() {
        thread::sleep(Duration::from_millis(5));
    }
    assert!(port.try_attach(b"").is_err());
    drop(last);
    let deadline = Instant::now() + DEADLINE;
    while port.try_attach(b"").is_err() {
        assert!(Instant::now() < deadline, "there is no room");
        thread::yield_now();
    }
    port.end();
}

/// Returns an unused path.
fn path(name: &str) -> PathBuf {
    env::temp_dir().join(format!("kiln-console-{name}-{}", process::id()))
}

#[test]
fn a_file_keeps_the_newest_output() {
    const KEEP: u64 = 64 << 10;
    let path = path("newest");
    fs::write(&path, "before").unwrap();
    let file = File::options().append(true).open(&path).unwrap();
    let mut written = File::open(&path).unwrap();
    fs::remove_file(&path).unwrap();
    let output = ConsoleOutput::file(file, Some(ByteSize::from_bytes(KEEP))).unwrap();
    let port = Port::with_output(None, output, None);
    // Waiting after each line makes the console write often and drop nothing.
    let mut client = port.attach();
    let line = numbers(1000);
    let mut largest = 0;
    for _ in 0..1000 {
        port.print(&line);
        let mut taken = vec![0; line.len()];
        client.read_exact(&mut taken).unwrap();
        largest = largest.max(written.metadata().unwrap().blocks() * 512);
    }
    drop(client);
    port.end();
    // APFS frees the storage of a hole later.
    let excess = if cfg!(target_os = "macos") {
        3 * KEEP
    } else {
        KEEP / 4 + 8192
    };
    assert!((KEEP..KEEP + excess).contains(&largest), "{largest}");
    let mut bytes = Vec::new();
    written.read_to_end(&mut bytes).unwrap();
    let expected = [b"before", &*line.repeat(1000)].concat();
    assert_eq!(bytes.len(), expected.len());
    let kept = bytes.len() - usize::try_from(KEEP).unwrap();
    assert!(bytes[kept..] == expected[kept..]);
    assert!(bytes[..6] == [0; 6]);
}

#[test]
fn readers_of_a_fifo_can_close_and_reopen_it() {
    let path = path("fifo");
    let port = Port::with_output(None, ConsoleOutput::fifo(&path).unwrap(), None);
    let mut first = File::open(&path).unwrap();
    port.print(b"first");
    let mut bytes = [0; 5];
    first.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes, b"first");
    drop(first);
    // There is no reader for a while, and the guest prints more than the FIFO and the console can
    // hold.
    let printed = OUTPUT_CAPACITY / 2;
    let started = Instant::now();
    port.print(&vec![b'x'; printed]);
    assert!(started.elapsed() < DEADLINE);
    thread::sleep(Duration::from_millis(20));
    let mut second = File::open(&path).unwrap();
    fs::remove_file(&path).unwrap();
    port.print(b"end");
    let ending = port.task.stop();
    let mut seen = String::new();
    second.read_to_string(&mut seen).unwrap();
    ending.recv_timeout(DEADLINE).unwrap();
    // The position of the losses depends on the size of each write of the console.
    let (kept, lost) = kept_and_lost(&seen);
    assert!(lost > 0);
    assert_eq!(kept.len() + lost, printed + b"end".len());
    let kept = kept.strip_suffix("end").unwrap();
    assert!(kept.bytes().all(|byte| byte == b'x'));
}

/// Returns the received output without the notes, and the total number of dropped bytes.
fn kept_and_lost(seen: &str) -> (String, usize) {
    let mut parts = seen.split("\r\n[kiln: ");
    let mut kept = parts.next().unwrap().to_owned();
    let mut lost = 0;
    for part in parts {
        let (count, rest) = part
            .split_once(" bytes of output were dropped]\r\n")
            .unwrap();
        lost += count.parse::<usize>().unwrap();
        kept.push_str(rest);
    }
    (kept, lost)
}

#[test]
fn a_fifo_without_a_reader_does_not_delay_the_end_of_the_console() {
    let path = path("unread");
    let output = ConsoleOutput::fifo(&path).unwrap();
    // The FIFO already exists.
    let again = ConsoleOutput::fifo(&path);
    fs::remove_file(&path).unwrap();
    assert!(again.is_ok());
    let port = Port::with_output(None, output, None);
    port.print(&vec![b'x'; OUTPUT_CAPACITY]);
    let started = Instant::now();
    port.end();
    assert!(started.elapsed() < 2 * LAST_OUTPUT_DEADLINE);
}

#[test]
fn a_halted_terminal_does_not_delay_clients() {
    let person = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
    grantpt(&person).unwrap();
    unlockpt(&person).unwrap();
    let name = ptsname(&person, Vec::new()).unwrap();
    let terminal = File::options()
        .write(true)
        .open(name.to_str().unwrap())
        .unwrap();
    let output = ConsoleOutput::standard(terminal.try_clone().unwrap(), None).unwrap();
    let port = Port::with_output(None, output, None);
    let mut client = port.attach();
    // Nobody reads the output of the terminal, which holds less than this.
    let line = [b'x'; 1000];
    for _ in 0..200 {
        port.print(&line);
        read_text(&mut client, line.len());
    }
    // The shell shares the original file, which must stay in blocking mode.
    assert!(!fcntl_getfl(&terminal).unwrap().contains(OFlags::NONBLOCK));
    let reader = thread::spawn(move || {
        let mut person = File::from(person);
        let mut seen = vec![0; 200 * 1000];
        person.read_exact(&mut seen).unwrap();
        seen
    });
    assert!(reader.join().unwrap().iter().all(|byte| *byte == b'x'));
    port.end();
}

#[test]
fn a_regular_file_is_refused_as_a_fifo() {
    let path = path("no-fifo");
    fs::write(&path, "").unwrap();
    let error = ConsoleOutput::fifo(&path).unwrap_err();
    fs::remove_file(&path).unwrap();
    assert!(error.to_string().contains("not a FIFO"), "{error}");
}

#[test]
fn output_beyond_the_rate_limit_is_delayed_except_at_the_end() {
    let (mut reader, writer) = pipe().unwrap();
    let rate = Rate {
        per_second: 100.try_into().unwrap(),
        burst: Some(0),
    };
    let limits = RateLimits::new(
        RateLimit {
            bandwidth: Some(rate),
            ..RateLimit::default()
        },
        None,
    );
    let output = ConsoleOutput::file(File::from(OwnedFd::from(writer)), None).unwrap();
    let port = Port::limited(None, output, None, limits);
    let started = Instant::now();
    let mut line = [0; 10];
    for _ in 0..3 {
        port.print(b"0123456789");
        reader.read_exact(&mut line).unwrap();
        assert_eq!(&line, b"0123456789");
    }
    // Each block takes 100 ms, and the last one is not awaited.
    assert!(started.elapsed() >= Duration::from_millis(190));
    // The guest does not wait, and neither does the last output.
    port.print(&[b'a'; 1000]);
    port.end();
    assert!(started.elapsed() < Duration::from_secs(5));
    let mut rest = String::new();
    reader.read_to_string(&mut rest).unwrap();
    assert_eq!(rest, "a".repeat(1000));
}

/// Asserts that the guest receives the Ctrl-C of a client despite endless other input.
fn assert_ctrl_c_arrives(port: &Port, client: &mut UnixStream) {
    // The buffers are full before the client types.
    thread::sleep(Duration::from_millis(100));
    client.write_all(&[3]).unwrap();
    // This is a multiple of the capacity of all buffers.
    let arrived = (0..100).any(|_| port.read(1000).contains(&3));
    assert!(arrived, "the guest received only the other input");
}

#[test]
fn a_client_with_endless_input_does_not_block_others() {
    let port = Port::new(None, null(), None);
    let mut busy = port.attach();
    let mut other = port.attach();
    let flood = thread::spawn(move || while busy.write_all(&[b'x'; 4096]).is_ok() {});
    assert_ctrl_c_arrives(&port, &mut other);
    port.end();
    flood.join().unwrap();
}

#[test]
fn an_endless_input_file_does_not_block_clients() {
    let port = Port::new(Some(File::open("/dev/zero").unwrap()), null(), None);
    let mut client = port.attach();
    assert_ctrl_c_arrives(&port, &mut client);
    port.end();
}

#[test]
fn a_rate_limit_does_not_delay_the_greeting_of_a_client() {
    let rate = Rate {
        per_second: 1.try_into().unwrap(),
        burst: Some(0),
    };
    let limit = RateLimit {
        bandwidth: Some(rate),
        ..RateLimit::default()
    };
    let limits = RateLimits::new(limit, None);
    // As after a large write, the next output is allowed in 17 minutes.
    limits.spend(ByteSize::from_kib(1));
    let output = ConsoleOutput::file(null(), None).unwrap();
    let port = Port::limited(None, output, None, limits);
    // This waits for the greeting for at most `DEADLINE`.
    drop(port.attach());
    port.end();
}
