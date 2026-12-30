//! Tests of the transfer of persistent overlays, without a guest.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::{env, fs, process};

use kiln_block::{Block, Disk, IoMethod, OverlayOutline, ReceivedOverlayFile, RingSupply, WhenNew};
use kiln_event_loop::Worker;
use kiln_image::ImageAccess;
use kiln_rate_limit::RateLimits;

use super::*;
use crate::migration::{CopiedOverlay, OverlayPass, OverlaySender};

/// The size of the disk in sectors.
const SECTORS: u64 = 32 << 10;

/// The size of a sector.
const SECTOR: usize = 512;

/// The sectors in an overlay, with their content.
type Sectors = BTreeMap<u64, Vec<u8>>;

/// A directory with the files of both hosts, which is deleted at the end of the test.
struct Hosts(PathBuf);

impl Hosts {
    /// Creates the directory with a base. Every byte of the base is 0xff.
    fn new(test: &str) -> Self {
        let name = format!("kiln-copied-overlays-{test}-{}", process::id());
        let hosts = Self(env::temp_dir().join(name));
        fs::create_dir(&hosts.0).unwrap();
        let size = usize::try_from(SECTORS).unwrap() * SECTOR;
        fs::write(hosts.file("base"), vec![0xff; size]).unwrap();
        hosts
    }

    fn file(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    fn base(&self) -> Disk {
        Disk::open(&self.file("base"), ImageAccess::ReadOnly, "disk0").unwrap()
    }

    /// Creates an overlay with these sectors.
    fn create_overlay(&self, name: &str, sectors: &Sectors) {
        let received = self
            .base()
            .receive_overlay(&self.file(name), &[], &contents());
        let mut received: ReceivedOverlayFile = received.unwrap();
        for (sector, data) in sectors {
            received.write(*sector..sector + 1, data).unwrap();
        }
        received.complete().unwrap();
        received.keep();
    }

    /// Returns a pass over all sectors of an overlay.
    fn pass_over(&self, name: &str) -> OverlayPass {
        let disk = self.base();
        let disk = disk.with_overlay(&self.file(name), &[], WhenNew::Refuse);
        let block = Block::new(
            vec![Arc::new(Worker::start("test").unwrap())],
            disk.unwrap(),
            IoMethod::Synchronous,
            Arc::new(RingSupply::until_confinement()),
            RateLimits::default(),
        );
        OverlayPass {
            disk: name.to_owned(),
            sectors: block.unwrap().begin_transfer().unwrap().begin_pass(),
        }
    }

    /// Returns all sectors of an overlay.
    fn sectors_of(&self, name: &str) -> Sectors {
        let mut sectors = Sectors::new();
        let read = self.pass_over(name).sectors.read(
            |_| true,
            |first, data| {
                let chunks = (first..).zip(data.chunks(SECTOR));
                sectors.extend(chunks.map(|(sector, data)| (sector, data.to_vec())));
                Ok(())
            },
        );
        assert!(read.unwrap().is_continue());
        sectors
    }

    /// Returns the outline of a VM whose first disk has its overlay at this path.
    fn outline(&self, overlay: &Path, copied: Vec<CopiedOverlay>) -> Outline {
        #[cfg(target_arch = "x86_64")]
        let processor = json!({ "cpuid": [], "arch_capabilities": null });
        #[cfg(target_arch = "aarch64")]
        let processor = json!([]);
        let outline = json!({
            "kiln": "1.2.3",
            "architecture": ARCH,
            "spec": {
                "boot": { "kernel": "/unused" },
                "memory": { "size": "16MiB" },
                "disks": [
                    { "id": "disk0", "path": self.file("base"), "overlay": overlay },
                    { "id": "disk1", "path": self.file("base"), "temporary_overlay": self.0 },
                ],
            },
            "processor": processor,
        });
        let outline: Outline = serde_json::from_value(outline).unwrap();
        Outline {
            copied_overlays: copied,
            ..outline
        }
    }
}

impl Drop for Hosts {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Returns the description of the contents of each overlay.
fn contents() -> OverlayOutline {
    OverlayOutline {
        sector_count: SECTORS,
        base_sector_count: SECTORS,
        below: 0,
    }
}

/// Returns the announcement of the copy for this disk.
fn copied(disk: &str) -> CopiedOverlay {
    CopiedOverlay::of(disk.to_owned(), &contents())
}

/// Returns scattered sectors, and a large range without gaps. Some of them contain zeros.
fn scattered_sectors() -> Sectors {
    let scattered = (0..20 << 10).filter(|sector| sector * sector % 7 < 3);
    let sectors = scattered.chain(24 << 10..SECTORS);
    let content = |sector: u64| match sector / 8 % 5 {
        0 => vec![0; SECTOR],
        other => vec![u8::try_from(other).unwrap(); SECTOR],
    };
    sectors.map(|sector| (sector, content(sector))).collect()
}

/// Returns both ends of a connection.
fn connection() -> [MigrationConnection; 2] {
    let (one, other) = UnixStream::pair().unwrap();
    [one, other].map(|socket| {
        let is_wanted = Arc::new(AtomicBool::new(true));
        MigrationConnection::new(OwnedFd::from(socket).into(), is_wanted).unwrap()
    })
}

#[test]
fn an_overlay_arrives_completely_and_is_removed_without_a_release() {
    let hosts = Hosts::new("complete");
    let expected = scattered_sectors();
    hosts.create_overlay("source", &expected);
    let (pass, copy) = (hosts.pass_over("source"), hosts.file("copy"));
    let outline = hosts.outline(&copy, vec![copied("disk0")]);
    let offer = Offer {
        outline: serde_json::to_vec(&outline).unwrap(),
        counter_hz: None,
    };
    let [source, destination] = connection();
    thread::scope(|scope| {
        scope.spawn(move || {
            let mut vm = DepartingVm::offer(source.clone(), source, &offer).unwrap();
            // The second pass replaces the sectors.
            for _ in 0..2 {
                let sent = OverlaySender::send(&mut vm, 0, &pass, |_| true).unwrap();
                assert!(sent.is_continue());
                vm.sync_sectors().unwrap();
            }
            vm.send_state(b"state").unwrap();
            // The source gives up instead of a release.
            drop(vm.finish().unwrap());
        });
        let (mut connection, offer) =
            Connection::receive(destination.clone(), destination).unwrap();
        let outline = serde_json::from_slice(&offer.outline).unwrap();
        let contents = Contents::prepare(&outline, &PassedFiles::default()).unwrap();
        assert!(copy.exists());
        connection.accept().unwrap();
        let (state, contents) = contents.fill(&mut connection).unwrap();
        assert_eq!(state, b"state");
        // A comparison with `assert_eq` would print all sectors.
        let is_complete = hosts.sectors_of("copy") == expected;
        assert!(is_complete);
        assert!(connection.confirm().is_err());
        contents.overlays.check_spec(&outline.spec).unwrap();
        let mut other = outline.spec.clone();
        other.disks[0].overlay = Some(hosts.file("source"));
        contents.overlays.check_spec(&other).unwrap_err();
        drop(contents);
    });
    assert!(!copy.exists());
    let is_unchanged = hosts.sectors_of("source") == expected;
    assert!(is_unchanged);
}

/// Returns the code of the refusal of this outline.
fn refusal_of(outline: &Outline) -> ErrorCode {
    let prepared = Contents::prepare(outline, &PassedFiles::default());
    prepared.map(drop).unwrap_err().code()
}

#[test]
fn a_file_of_the_destination_is_not_replaced() {
    let hosts = Hosts::new("existing");
    let overlay = hosts.file("overlay");
    fs::write(&overlay, "other data").unwrap();
    let outline = hosts.outline(&overlay, vec![copied("disk0")]);
    assert_eq!(refusal_of(&outline), ErrorCode::OverlayNotUsable);
    assert_eq!(fs::read(&overlay).unwrap(), b"other data");
}

#[test]
fn an_open_file_cannot_receive_an_overlay() {
    let hosts = Hosts::new("passed");
    let outline = hosts.outline(Path::new("/dev/fd/0"), vec![copied("disk0")]);
    assert_eq!(refusal_of(&outline), ErrorCode::OverlayNotUsable);
}

#[test]
fn invalid_announcements_of_overlays_leave_no_file() {
    let hosts = Hosts::new("invalid");
    let overlay = hosts.file("overlay");
    let announcements = [
        vec![copied("disk2")],
        // The second one is refused after the creation of the first file.
        vec![copied("disk0"), copied("disk0")],
        vec![copied("disk0"), copied("disk1")],
        vec![CopiedOverlay::of(
            "disk0".to_owned(),
            &OverlayOutline {
                below: 7,
                ..contents()
            },
        )],
        vec![CopiedOverlay::of(
            "disk0".to_owned(),
            &OverlayOutline {
                sector_count: u64::MAX,
                ..contents()
            },
        )],
        vec![CopiedOverlay::of(
            "disk0".to_owned(),
            &OverlayOutline {
                sector_count: SECTORS - 1,
                ..contents()
            },
        )],
    ];
    for announcement in announcements {
        let outline = hosts.outline(&overlay, announcement);
        let code = refusal_of(&outline);
        assert!(!overlay.exists(), "{code}: {:?}", outline.copied_overlays);
    }
}

#[test]
fn an_earlier_version_refuses_copied_overlays() {
    let hosts = Hosts::new("earlier");
    let fields = |copied| {
        let outline = hosts.outline(&hosts.file("overlay"), copied);
        let Value::Object(outline) = serde_json::to_value(&outline).unwrap() else {
            unreachable!("an outline is an object");
        };
        outline.keys().cloned().collect::<Vec<_>>()
    };
    // Kiln 1.0 refuses fields that it does not know, and otherwise the outline is as before.
    assert!(!fields(Vec::new()).contains(&"copied_overlays".to_owned()));
    assert!(fields(vec![copied("disk0")]).contains(&"copied_overlays".to_owned()));
}
