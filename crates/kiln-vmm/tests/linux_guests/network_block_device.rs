//! A network block device of the host kernel, with a server in this test.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::mem;
use std::net::Shutdown;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use kiln_lab_files::lab_directory;

use rustix::ioctl::{IntegerSetter, NoArg, Opcode, ioctl, opcode};

/// The only device, because the tests load the module with one device.
const PATH: &str = "/dev/nbd0";

/// The magic numbers of requests and responses.
const REQUEST_MAGIC: u32 = 0x2560_9513;
const RESPONSE_MAGIC: u32 = 0x6744_6698;

/// The time limit for the host.
const PATIENCE: Duration = Duration::from_secs(5);

/// The size of a request header.
const REQUEST_SIZE: usize = 28;

/// The size of a block.
const BLOCK_SIZE: usize = 512;

/// The supported types of requests.
const READ: u32 = 0;
const WRITE: u32 = 1;
const FLUSH: u32 = 3;

/// The error of a refused write, which is `EIO`.
const INPUT_OUTPUT_ERROR: u32 = 5;

/// The server supports flushes. The first bit declares that the flags are valid.
const FLAGS: usize = 1 | 1 << 2;

/// The ioctls of the device, from `linux/nbd.h`.
const SET_SOCKET: Opcode = opcode::none(0xab, 0);
const SET_BLOCK_SIZE: Opcode = opcode::none(0xab, 1);
const SERVE: Opcode = opcode::none(0xab, 3);
const CLEAR_SOCKET: Opcode = opcode::none(0xab, 4);
const SET_BLOCK_COUNT: Opcode = opcode::none(0xab, 7);
const SET_FLAGS: Opcode = opcode::none(0xab, 10);

/// The state of the server.
pub(crate) struct Served {
    /// The contents of the disk.
    pub(crate) content: Vec<u8>,
    /// The number of flush requests.
    pub(crate) flush_count: usize,
    /// The duration of the next flush. All others take no time.
    pub(crate) next_flush_time: Duration,
    /// The server answers a write that contains these bytes with an error, and ignores it.
    pub(crate) refused: Option<&'static [u8]>,
    /// The number of refused writes.
    pub(crate) refusal_count: usize,
}

/// The lock file for the module, which is shared with other test programs, such as those of the Go
/// package.
const LOCK_FILE: &str = "network-block-devices.lock";

/// The device. A drop disconnects it and removes the kernel module.
pub(crate) struct NetworkBlockDevice {
    _lock: File,
    /// The kernel side of the connection, if there is a server.
    connection: Option<UnixStream>,
    threads: Vec<JoinHandle<()>>,
}

impl NetworkBlockDevice {
    /// Loads the module, and creates a device without a server. Waits for other tests first.
    pub(crate) fn new() -> Self {
        let lock = File::create(lab_directory().join(LOCK_FILE)).unwrap();
        lock.lock().unwrap();
        // A test whose process ends with a stuck disk cannot remove the module itself.
        assert!(
            !Path::new(PATH).exists() || removes_module(),
            "{PATH} is already in use"
        );
        assert!(modprobe(&["nbd", "nbds_max=1", "max_part=0"]));
        let device = Self {
            _lock: lock,
            connection: None,
            threads: Vec::new(),
        };
        wait_until(|| Path::new(PATH).exists());
        device
    }

    /// Connects the device to a server with a disk of zeros, which closes the connection at a read
    /// of the byte `end`. Returns the state of the server. The server does not respond while the
    /// state is locked.
    pub(crate) fn serve(&mut self, size: usize, end: usize) -> Arc<Mutex<Served>> {
        let (connection, other_end) = UnixStream::pair().unwrap();
        let served = Arc::new(Mutex::new(Served {
            content: vec![0; size],
            flush_count: 0,
            next_flush_time: Duration::ZERO,
            refused: None,
            refusal_count: 0,
        }));
        let kernels = connection.try_clone().unwrap();
        self.connection = Some(connection);
        let shared = Arc::clone(&served);
        // The function returns an error when the connection ends.
        let serving_requests = move || drop(serve_requests(other_end, &shared, end));
        self.threads.push(thread::spawn(serving_requests));
        let serving = move || connect(&kernels, size);
        self.threads.push(thread::spawn(serving));
        let expected = u64::try_from(size).unwrap();
        wait_until(|| {
            let mut file = File::open(PATH).unwrap();
            file.seek(SeekFrom::End(0)).unwrap() == expected
        });
        served
    }

    /// Changes the size of the device while it is in use.
    pub(crate) fn resize(&self, size: usize) {
        assert!(self.connection.is_some());
        let device = OpenOptions::new().read(true).write(true).open(PATH);
        set::<SET_BLOCK_COUNT>(&device.unwrap(), size / BLOCK_SIZE).unwrap();
    }

    /// Returns the path of the device.
    pub(crate) fn path() -> &'static Path {
        Path::new(PATH)
    }
}

impl Drop for NetworkBlockDevice {
    fn drop(&mut self) {
        if let Some(connection) = &self.connection {
            let _ = connection.shutdown(Shutdown::Both);
        }
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        if !removes_module() {
            eprintln!("cannot remove the module nbd");
        }
    }
}

/// Removes the module once nobody uses the device. Returns whether this succeeded.
fn removes_module() -> bool {
    // Host services open a changed device briefly.
    let started = Instant::now();
    while !modprobe(&["--remove", "--quiet", "nbd"]) {
        if started.elapsed() > PATIENCE {
            return false;
        }
        thread::sleep(Duration::from_millis(20));
    }
    true
}

/// Loads or removes a module. Returns whether the command succeeded.
fn modprobe(arguments: &[&str]) -> bool {
    let status = Command::new("modprobe").args(arguments).status();
    status.is_ok_and(|status| status.success())
}

/// Waits until a condition is met.
fn wait_until(is_met: impl Fn() -> bool) {
    let started = Instant::now();
    while !is_met() {
        assert!(started.elapsed() < PATIENCE, "not in time");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Attaches a connection to the device, and serves it in the kernel until the connection ends.
fn connect(connection: &UnixStream, size: usize) {
    let device = OpenOptions::new().read(true).write(true).open(PATH);
    let device = device.unwrap();
    let socket = usize::try_from(connection.as_raw_fd()).unwrap();
    set::<SET_SOCKET>(&device, socket).unwrap();
    set::<SET_BLOCK_SIZE>(&device, BLOCK_SIZE).unwrap();
    set::<SET_BLOCK_COUNT>(&device, size / BLOCK_SIZE).unwrap();
    set::<SET_FLAGS>(&device, FLAGS).unwrap();
    // The first ioctl returns an error, because the connection ends without a disconnect request.
    let _ = run::<SERVE>(&device);
    let _ = run::<CLEAR_SOCKET>(&device);
}

/// Sets a numeric parameter of the device.
#[expect(unsafe_code, reason = "no crate provides the ioctls of this device")]
fn set<const OPCODE: Opcode>(device: &File, number: usize) -> rustix::io::Result<()> {
    // SAFETY: The ioctls with this function take a number, not an address.
    unsafe { ioctl(device, IntegerSetter::<OPCODE>::new_usize(number)) }
}

/// Executes an operation of the device.
#[expect(unsafe_code, reason = "no crate provides the ioctls of this device")]
fn run<const OPCODE: Opcode>(device: &File) -> rustix::io::Result<()> {
    // SAFETY: The ioctls with this function take no argument.
    unsafe { ioctl(device, NoArg::<OPCODE>::new()) }
}

/// Responds to the requests of the kernel until the connection ends.
fn serve_requests(mut stream: UnixStream, served: &Mutex<Served>, end: usize) -> io::Result<()> {
    loop {
        let mut request = [0; REQUEST_SIZE];
        stream.read_exact(&mut request)?;
        let word = |at: usize| u32::from_be_bytes(request[at..at + 4].try_into().unwrap());
        assert_eq!(word(0), REQUEST_MAGIC);
        let position = u64::from_be_bytes(request[16..24].try_into().unwrap());
        let start = usize::try_from(position).unwrap();
        let range = start..start + usize::try_from(word(24)).unwrap();
        // The upper half contains flags, which this server does not support.
        let kind = word(4) & 0xffff;
        if kind == READ && range.contains(&end) {
            return stream.shutdown(Shutdown::Both);
        }
        let mut served = served.lock().unwrap();
        let mut response = [&RESPONSE_MAGIC.to_be_bytes()[..], &[0; 4], &request[8..16]].concat();
        match kind {
            READ => response.extend_from_slice(&served.content[range]),
            WRITE => {
                let mut content = vec![0; range.len()];
                stream.read_exact(&mut content)?;
                let is_refused = served.refused.is_some_and(|refused| {
                    let mut windows = content.windows(refused.len());
                    windows.any(|window| window == refused)
                });
                if is_refused {
                    served.refusal_count += 1;
                    response[4..8].copy_from_slice(&INPUT_OUTPUT_ERROR.to_be_bytes());
                } else {
                    served.content[range].copy_from_slice(&content);
                }
            }
            FLUSH => {
                served.flush_count += 1;
                thread::sleep(mem::take(&mut served.next_flush_time));
            }
            // The kernel disconnects.
            _ => return Ok(()),
        }
        stream.write_all(&response)?;
    }
}
