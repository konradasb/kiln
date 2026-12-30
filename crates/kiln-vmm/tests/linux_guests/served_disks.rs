//! Guests whose root disk a disk server fetches on demand.

use std::fs::{File, OpenOptions};
use std::num::NonZeroU32;
use std::thread::{self, JoinHandle};

use kiln_disk_protocol::{DiskServer, Part, Pieces};
use kiln_error_codes::ErrorCode;
use kiln_lab_files::lab_root_disk;
use kiln_spec::{
    DiskServerSpec, DiskSpec, MemoryLoad, OnDiskTimeout, SerialOutput, VmSpec, VsockSpec,
};
use kiln_vmm::{Action, StopReason, Vm, VmState};

use crate::lazy_restore::wait_until_stopped;
use crate::machine::spec;
use crate::overlays::start;
use crate::scratch_file::ScratchFile;
use crate::snapshots::{restore, save_paused};
use crate::vsock::ask;

/// The size of a piece.
const PIECE_SIZE: u64 = 64 << 10;

/// Reads the whole disk.
const SUM: &str = "echo 3 >/proc/sys/vm/drop_caches; busybox md5sum </dev/vda";

/// The files of a disk server for the root filesystem of the lab.
struct Files {
    socket: ScratchFile,
    cache: ScratchFile,
    vsock: ScratchFile,
}

impl Files {
    fn new(name: &str) -> Self {
        let file = |kind| ScratchFile::new(&format!("{name}-{kind}"));
        Self {
            socket: file("server"),
            cache: file("cache"),
            vsock: file("vsock"),
        }
    }

    /// Returns the spec of a VM that runs commands.
    fn spec(&self, server: DiskServerSpec) -> VmSpec {
        let mut spec = spec();
        spec.serial.output = SerialOutput::None;
        spec.boot.extra_arguments = Some("init=/sbin/init".to_owned());
        spec.disks.push(DiskSpec {
            read_only: true,
            server: Some(server),
            ..DiskSpec::new(self.socket.path())
        });
        spec.vsock = Some(VsockSpec {
            socket: Some(self.vsock.path().to_owned()),
            ..VsockSpec::default()
        });
        spec
    }

    /// Returns the image, and an empty cache file.
    fn images(&self) -> (File, File) {
        let image = File::open(lab_root_disk()).unwrap();
        let mut options = OpenOptions::new();
        let options = options.read(true).write(true).create_new(true);
        let cache = options.open(self.cache.path()).unwrap();
        cache.set_len(image.metadata().unwrap().len()).unwrap();
        (image, cache)
    }

    /// Serves one VM after the other in another thread. Returns the ranges that each has requested.
    fn serve(&self, vm_count: usize) -> JoinHandle<Vec<Vec<Part>>> {
        let (image, cache) = self.images();
        let server = DiskServer::listen(self.socket.path()).unwrap();
        thread::spawn(move || {
            let serve = |_| {
                let mut client = server.accept().unwrap();
                client.serve(&image, &cache, PIECE_SIZE).unwrap()
            };
            (0..vm_count).map(serve).collect()
        })
    }
}

/// Returns the number of requested bytes.
fn size_of(wanted: &[Part]) -> u64 {
    wanted.iter().map(|part| part.size).sum()
}

#[test]
#[ignore = "needs a lab host"]
fn linux_boots_from_a_disk_server() {
    let files = Files::new("served-boot");
    let server = files.serve(2);
    let mut vm = start(files.spec(DiskServerSpec::new("root")));
    assert_eq!(ask(files.vsock.path(), "echo ready"), "ready\n\nexit 0\n");
    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, "served-boot");
    drop(vm);

    // The restored VM has its own connection. Its server reports no piece as ready, so Kiln
    // requests the whole disk again.
    let mut vm = restore(&saved, MemoryLoad::Lazy);
    vm.act(Action::Resume).unwrap();
    let sum = ask(files.vsock.path(), SUM);
    drop(vm);
    let wanted = server.join().unwrap();
    let size = lab_root_disk().metadata().unwrap().len();
    println!("{} of {size} bytes for the boot", size_of(&wanted[0]));
    assert!(size_of(&wanted[0]) < size / 2);
    assert!(size_of(&wanted[1]) >= size);

    let mut local = files.spec(DiskServerSpec::new("root"));
    local.disks[0].server = None;
    local.disks[0].path = lab_root_disk();
    let _vm = start(local);
    assert_eq!(ask(files.vsock.path(), SUM), sum);
}

#[test]
#[ignore = "needs a lab host"]
fn a_silent_disk_server_stops_the_vm() {
    let files = Files::new("served-silence");
    let server = DiskServerSpec {
        timeout_ms: NonZeroU32::new(500),
        on_timeout: OnDiskTimeout::Stop,
        ..DiskServerSpec::new("root")
    };
    let mut missing = files.spec(server.clone());
    missing.name_devices();
    let error = Vm::new(missing.clone(), None).unwrap_err();
    assert_eq!(error.code(), ErrorCode::DiskNotServed, "{error}");
    assert!(error.to_string().contains("disk `disk0`"), "{error}");

    let (image, cache) = files.images();
    let listener = DiskServer::listen(files.socket.path()).unwrap();
    let client = thread::spawn(move || {
        let mut client = listener.accept().unwrap();
        let pieces = Pieces::new(image.metadata().unwrap().len(), PIECE_SIZE).unwrap();
        client.greet(pieces, &cache).unwrap();
        // The connection stays open.
        client
    });
    let mut vm = start(missing);
    let _client = client.join().unwrap();
    // The waiting read does not prevent the next start, whose reads wait in turn.
    for _ in 0..2 {
        wait_until_stopped(&mut vm);
        assert_eq!(vm.state(), VmState::Stopped);
        let stop = vm.stop_cause().unwrap();
        assert_eq!(stop.reason, StopReason::Failed);
        let error = stop.error.as_ref().unwrap();
        assert_eq!(error.code(), ErrorCode::DiskNotServed, "{error}");
        assert!(error.to_string().contains("within 500ms"), "{error}");
        vm.act(Action::Start).unwrap();
    }
}
