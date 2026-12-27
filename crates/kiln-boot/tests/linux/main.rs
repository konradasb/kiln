//! Boots the Linux kernel of the lab, and checks that it finds all boot parameters.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "a test fails by panicking")]

#[cfg(target_arch = "aarch64")]
mod aarch64;
#[cfg(target_arch = "x86_64")]
mod x86_64;

use std::env;
use std::fs::File;
use std::io::Write;
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use kiln_hypervisor::{DeviceAccess, Vcpu, VcpuStop};
use kiln_units::GuestAddress;

/// The timeout of a boot, which normally takes less than a second.
const DEADLINE: Duration = Duration::from_secs(15);

/// The offset of the line status register of a serial port.
const LINE_STATUS: u64 = 5;

/// An output-only serial port. No other device exists.
struct Console {
    /// The first I/O port on x86-64, or the first address on aarch64.
    start: u64,
    /// The output of the guest.
    output: Mutex<Vec<u8>>,
}

impl Console {
    fn read(&self, address: u64, data: &mut [u8]) {
        let is_status = address == self.start + LINE_STATUS;
        // The transmitter is empty.
        data.fill(if is_status { 0x60 } else { 0 });
    }

    fn write(&self, address: u64, data: &[u8]) {
        if address == self.start {
            self.output.lock().unwrap().extend(data);
        }
    }
}

impl DeviceAccess for Console {
    fn read_port(&self, port: u16, data: &mut [u8]) {
        self.read(port.into(), data);
    }

    fn write_port(&self, port: u16, data: &[u8]) {
        self.write(port.into(), data);
    }

    fn read_memory(&self, address: GuestAddress, data: &mut [u8]) {
        self.read(address.as_u64(), data);
    }

    fn write_memory(&self, address: GuestAddress, data: &[u8]) {
        self.write(address.as_u64(), data);
    }

    fn end_interrupt(&self, _vector: u8) {}
}

/// Runs a guest until it resets, and returns its console output. `serial_port` is the start of the
/// serial port.
fn run_until_reset(vcpus: Vec<Box<dyn Vcpu>>, serial_port: u64) -> String {
    let console = Arc::new(Console {
        start: serial_port,
        output: Mutex::default(),
    });
    let (sender, stopped) = mpsc::channel();
    for mut vcpu in vcpus {
        let (sender, devices) = (sender.clone(), Arc::clone(&console));
        // If the guest hangs, its threads end with the process.
        thread::spawn(move || sender.send(vcpu.run(&*devices)));
    }
    let stop = stopped.recv_timeout(DEADLINE);
    let output = String::from_utf8_lossy(&console.output.lock().unwrap()).into_owned();
    assert!(
        matches!(stop, Ok(Ok(VcpuStop::Reset | VcpuStop::TripleFault))),
        "{stop:?}:\n{output}"
    );
    output
}

/// Checks that the output contains each text in `expected`, and none in `unexpected`.
fn check_output(output: &str, expected: &[&str], unexpected: &[&str]) {
    println!("{output}");
    for expected in expected {
        assert!(output.contains(expected), "no {expected:?} in:\n{output}");
    }
    for unexpected in unexpected {
        assert!(!output.contains(unexpected), "{unexpected:?} in:\n{output}");
    }
}

/// Returns an archive with one file, `/init`, which is not a valid program.
fn initramfs() -> File {
    let mut archive = Vec::new();
    for (name, mode, content) in [("init", 0o100_755, "not a program"), ("TRAILER!!!", 0, "")] {
        let fields = [
            1,
            mode,
            0,
            0,
            1,
            0,
            content.len(),
            0,
            0,
            0,
            0,
            name.len() + 1,
            0,
        ];
        archive.extend(b"070701");
        for field in fields {
            archive.extend(format!("{field:08x}").bytes());
        }
        for text in [&format!("{name}\0"), content] {
            archive.extend(text.bytes());
            archive.resize(archive.len().next_multiple_of(4), 0);
        }
    }
    file(&archive)
}

/// Returns an unlinked file with this content.
fn file(content: &[u8]) -> File {
    let path = env::temp_dir().join(format!("kiln-boot-{:?}", thread::current().id()));
    let mut file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&path)
        .unwrap();
    std::fs::remove_file(path).unwrap();
    file.write_all(content).unwrap();
    file
}
