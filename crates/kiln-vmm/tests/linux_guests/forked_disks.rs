//! The writes of guests to their disks after a fork.

use std::fs::{self, File};
use std::io::pipe;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use kiln_confinement::ThreadKind;
use kiln_error_codes::ErrorCode;
use kiln_spec::{MemoryLoad, SavedClock, SpecOverrides};
use kiln_vmm::{
    Action, Child, ChildVsock, LayerCounts, MergedLayer, NewOverlay, Saved, SavedVm, merge_layers,
};
use serde_json::json;

use crate::confined_vm::ConfinedVm;
use crate::forks::{child, confine, end, no_console};
use crate::overlays::{READ, empty_disk, serving, start, write};
use crate::own_process::{fork, has_run_alone};
use crate::snapshots::{Directory, save_paused};
use crate::vsock::ask;

/// The time limit for a merge.
const DEADLINE: Duration = Duration::from_secs(60);

/// Writes from the guest with direct I/O, without a flush.
fn change(socket: &Path, text: &str) {
    let answer = ask(socket, &write(text));
    assert!(answer.ends_with("exit 0\n"), "{answer}");
}

fn content(socket: &Path) -> String {
    ask(socket, READ).replace("\nexit 0\n", "")
}

#[test]
#[ignore = "needs a lab host"]
fn each_guest_has_its_own_disk_after_a_fork() {
    if has_run_alone() {
        return;
    }
    let base = empty_disk("forked-base");
    let directory = Directory::new("forked-disks");
    let at = |name: &str| directory.0.join(name);
    let mut spec = serving(base.path(), &at("first.overlay"), &at("parent"));
    (spec.cpu.count, spec.io.workers, spec.disks[1].queues) = (2, 2, 2);
    spec.lifecycle.forkable = true;
    let mut vm = start(spec.clone());
    change(&at("parent"), "earlier");

    let (end_reader, end_writer) = pipe().unwrap();
    // The client opens all of these files, because the VM process no longer can.
    let overlay = |name: &str| NewOverlay::create(&at(&format!("{name}.overlay"))).unwrap();
    let vsock = |name: &str| ChildVsock {
        listener: UnixListener::bind(at(name)).unwrap(),
        path: at(name),
        guest_cid: None,
    };
    let of_children =
        ["one", "two"].map(|name| (name, no_console(), vsock(name), vec![overlay(name)]));
    let without = ("three", no_console(), vsock("three"), Vec::new());
    let of_parent = overlay("parent");
    let (children, mut vm): (Vec<_>, _) = thread::spawn(move || {
        confine(&vm);
        let child = |(name, console, vsock, overlays)| Child {
            vsock: Some(vsock),
            overlays,
            ..child(name, console, end_reader.try_clone().unwrap().into())
        };
        let refused = fork(&mut vm, vec![child(without)], Vec::new()).unwrap_err();
        assert_eq!(refused.code(), ErrorCode::InvalidValue, "{refused}");
        let forked = fork(&mut vm, of_children.map(child).into(), vec![of_parent]);
        let forked = forked.unwrap();
        let children = forked.children.into_iter().map(Result::unwrap);
        // The settler must also exit successfully.
        (children.chain(forked.settler).collect(), vm)
    })
    .join()
    .unwrap();

    let sockets = ["parent", "one", "two"].map(&at);
    for socket in &sockets {
        assert_eq!(content(socket), "earlier");
    }
    change(&sockets[0], "parents");
    change(&sockets[1], "of_one!");
    let expected = ["parents", "of_one!", "earlier"];
    assert_eq!(sockets.each_ref().map(|socket| content(socket)), expected);
    end(children, end_writer);

    // The parent can be saved, and its spec contains all layers of the disk.
    let disk = &vm.spec().disks[1];
    assert_eq!(disk.layers, [at("first.overlay")]);
    assert_eq!(disk.overlay.as_deref(), Some(&*at("parent.overlay")));
    vm.act(Action::Pause).unwrap();
    let saved = save_paused(&mut vm, "forked-vm");
    let after = vm.spec().clone();
    drop(vm);
    let restored: PathBuf = at("restored");
    let mut saved = SavedVm::open(&saved.0).unwrap();
    let overrides = json!({ "vsock": { "socket": restored } });
    let overrides = SpecOverrides::from_value(overrides).unwrap();
    saved.override_spec(&overrides).unwrap();
    let vm = saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None);
    let mut vm = vm.unwrap();
    vm.act(Action::Resume).unwrap();
    assert_eq!(content(&restored), "parents");
    drop(vm);

    // The previous layer is read-only, because other layers can depend on it.
    let refused = kiln_vmm::Vm::new(spec, None).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::OverlayNotUsable, "{refused}");
    assert!(refused.fix().unwrap().contains("layers"));
    let _ = fs::remove_file(at("parent"));
    let _vm = start(after);
    assert_eq!(content(&at("parent")), "parents");
}

#[test]
#[ignore = "needs a lab host"]
fn temporary_files_are_removed_with_the_last_guest() {
    if has_run_alone() {
        return;
    }
    let base = empty_disk("temporary-base");
    let directory = Directory::new("temporary-disks");
    let at = |name: &str| directory.0.join(name);
    let overlays = at("overlays");
    fs::create_dir(&overlays).unwrap();
    let mut spec = serving(base.path(), &at("unused"), &at("parent"));
    spec.disks[1].overlay = None;
    spec.disks[1].temporary_overlay = Some(overlays.clone());
    spec.lifecycle.forkable = true;
    let mut vm = start(spec.clone());
    let disks = vm.spec().disks.clone();
    change(&at("parent"), "earlier");

    let (end_reader, end_writer) = pipe().unwrap();
    let temporary = || vec![NewOverlay::create_temporary(&overlays).unwrap()];
    let (of_child, of_parent) = (temporary(), temporary());
    let kept = vec![NewOverlay::create(&at("kept")).unwrap()];
    let console = no_console();
    let vsock = ChildVsock {
        listener: UnixListener::bind(at("child")).unwrap(),
        path: at("child"),
        guest_cid: None,
    };
    let (forked, mut vm) = thread::spawn(move || {
        confine(&vm);
        let refused = fork(&mut vm, Vec::new(), kept).unwrap_err();
        assert_eq!(refused.code(), ErrorCode::InvalidValue, "{refused}");
        let child = Child {
            vsock: Some(vsock),
            overlays: of_child,
            ..child("child", console, end_reader.into())
        };
        (fork(&mut vm, vec![child], of_parent).unwrap(), vm)
    })
    .join()
    .unwrap();
    assert_eq!(forked.settler, None);
    assert_eq!(vm.spec().disks, disks);

    change(&at("parent"), "parents");
    assert_eq!(content(&at("child")), "earlier");
    vm.act(Action::Pause).unwrap();
    let refused = vm.save(Directory::new("not-saved").files()).unwrap_err();
    assert_eq!(refused.code(), ErrorCode::DiskNotSaveable, "{refused}");
    vm.act(Action::Resume).unwrap();
    assert_eq!(content(&at("parent")), "parents");

    // The child still has the data of its parent after the parent has gone.
    drop(vm);
    assert_eq!(content(&at("child")), "earlier");
    end(
        forked.children.into_iter().map(Result::unwrap).collect(),
        end_writer,
    );
    assert_eq!(fs::read_dir(&overlays).unwrap().count(), 0);
    let _ = fs::remove_file(at("parent"));
    let _vm = start(spec);
    assert_eq!(content(&at("parent")), "\0".repeat(7));
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_guest_keeps_its_disk_with_a_merged_layer() {
    if has_run_alone() {
        return;
    }
    let base = empty_disk("merged-base");
    let directory = Directory::new("merged-disks");
    let at = |name: &str| directory.0.join(name);
    let mut spec = serving(base.path(), &at("first"), &at("vsock"));
    (spec.cpu.count, spec.io.workers, spec.disks[1].queues) = (2, 2, 2);
    spec.lifecycle.forkable = true;
    let vm = ConfinedVm::new(start(spec), ThreadKind::ForkingControl);
    let socket = at("vsock");
    let (end_reader, end_writer) = pipe().unwrap();
    let mut children = Vec::new();
    for (written, next) in [("lowest!", "second"), ("highest", "third")] {
        change(&socket, written);
        let end = end_reader.try_clone().unwrap().into();
        let vsock = ChildVsock {
            listener: UnixListener::bind(at(&format!("{next}.sock"))).unwrap(),
            path: at(&format!("{next}.sock")),
            guest_cid: None,
        };
        let of_child = NewOverlay::create(&at(&format!("{next}.child"))).unwrap();
        let of_parent = NewOverlay::create(&at(next)).unwrap();
        let console = no_console();
        let forked = vm.call(move |vm| {
            let child = Child {
                vsock: Some(vsock),
                overlays: vec![of_child],
                ..child(next, console, end)
            };
            fork(vm, vec![child], vec![of_parent])
        });
        let forked = forked.unwrap();
        children.extend(forked.children.into_iter().map(Result::unwrap));
        children.extend(forked.settler);
    }

    let layers = [at("first"), at("second")];
    merge_layers(&layers, &at("merged"), || true).unwrap();
    merge_layers(&layers[..1], &at("other"), || true).unwrap();
    let replace = |id: &'static str, count, name: &str| {
        let path = at(name);
        let file = File::open(&path).unwrap();
        vm.call(move |vm| {
            let replaced = vm.use_merged_layer(id, MergedLayer { count, path, file });
            let layers = vm.spec().disks[1].layers.clone();
            (replaced.map_err(|error| error.code()), layers)
        })
    };
    // The file has the content of another number of layers, or is still in use by the guest.
    let id = "disk1";
    for (id, count, name, code) in [
        (id, 2, "other", ErrorCode::OverlayNotUsable),
        (id, 1, "merged", ErrorCode::OverlayNotUsable),
        (id, 3, "merged", ErrorCode::InvalidValue),
        (id, 0, "merged", ErrorCode::InvalidValue),
        (id, 2, "third", ErrorCode::DiskInUse),
        ("disk9", 2, "merged", ErrorCode::DeviceNotFound),
    ] {
        let refused = (Err(code), layers.to_vec());
        assert_eq!(replace(id, count, name), refused, "{id} {count} {name}");
        assert_eq!(content(&socket), "highest");
    }
    assert_eq!(replace(id, 2, "merged"), (Ok(()), vec![at("merged")]));
    assert_eq!(content(&socket), "highest");
    change(&socket, "changed");
    assert_eq!(content(&socket), "changed");
    // The child still has the original layers.
    assert_eq!(content(&at("third.sock")), "highest");
    end(children, end_writer);
}

#[test]
#[ignore = "needs a lab host"]
fn a_running_guest_keeps_its_disk_with_a_merged_temporary_overlay() {
    if has_run_alone() {
        return;
    }
    let base = empty_disk("unlisted-base");
    let directory = Directory::new("unlisted-disks");
    let at = |name: &str| directory.0.join(name);
    let socket = at("vsock");
    let mut spec = serving(base.path(), &at("unused"), &socket);
    spec.disks[1].overlay = None;
    spec.disks[1].temporary_overlay = Some(directory.0.clone());
    spec.lifecycle.forkable = true;
    let vm = ConfinedVm::new(start(spec), ThreadKind::ForkingControl);
    change(&socket, "earlier");
    let (end_reader, end_writer) = pipe().unwrap();
    let vsock = ChildVsock {
        listener: UnixListener::bind(at("child.sock")).unwrap(),
        path: at("child.sock"),
        guest_cid: None,
    };
    let [of_child, of_parent] =
        [(); 2].map(|()| NewOverlay::create_temporary(&directory.0).unwrap());
    let console = no_console();
    let forked = vm.call(move |vm| {
        let child = Child {
            vsock: Some(vsock),
            overlays: vec![of_child],
            ..child("child", console, end_reader.into())
        };
        fork(vm, vec![child], vec![of_parent])
    });
    let children: Vec<_> = forked.unwrap().children;
    let children = children.into_iter().map(Result::unwrap).collect();

    let begin = |id: &'static str, name: &str| {
        let mut options = File::options();
        let options = options.write(true).create(true).truncate(false);
        let file = options.open(at(name)).unwrap();
        vm.call(move |vm| {
            let begun = vm.merge_unlisted_layers(id, file);
            begun.map_err(|error| error.code())
        })
    };
    assert_eq!(begin("disk9", "merged"), Err(ErrorCode::DeviceNotFound));
    // The result of a cancelled merge is not reported to the next client.
    assert_eq!(begin("disk1", "cancelled"), Ok(()));
    vm.call(kiln_vmm::Vm::cancel_snapshot);
    assert_eq!(begin("disk1", "merged"), Ok(()));
    let deadline = Instant::now() + DEADLINE;
    let saved = loop {
        let outcome = vm.call(|vm| {
            vm.take_events();
            vm.take_snapshot_outcome()
        });
        if let Some(outcome) = outcome {
            break outcome.unwrap();
        }
        assert!(Instant::now() < deadline, "the layer is not merged");
        thread::sleep(Duration::from_millis(1));
    };
    let counts = LayerCounts {
        listed: 0,
        unlisted: 1,
    };
    assert_eq!(saved, Saved::Layers(counts));
    assert_eq!(
        begin("disk1", "merged"),
        Err(ErrorCode::OverlayNotUsable),
        "the file is not empty"
    );
    let (path, file) = (at("merged"), File::open(at("merged")).unwrap());
    let layers = vm.call(move |vm| {
        let count = counts.unlisted;
        let merged = MergedLayer { count, path, file };
        vm.use_merged_layer("disk1", merged).unwrap();
        vm.spec().disks[1].layers.clone()
    });
    assert_eq!(layers, [at("merged")]);
    assert_eq!(content(&socket), "earlier");
    change(&socket, "changed");
    assert_eq!(content(&socket), "changed");
    assert_eq!(content(&at("child.sock")), "earlier");
    end(children, end_writer);
}
