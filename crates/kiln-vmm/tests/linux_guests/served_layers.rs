//! Guests whose disks in a snapshot come from a disk server.

use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;

use kiln_disk_protocol::{DiskServer, Pieces};
use kiln_error_codes::ErrorCode;
use kiln_snapshot::{DiskContents, SnapshotId};
use kiln_spec::{LayerServerSpec, MemoryLoad, SavedClock, SpecOverrides};
use kiln_vmm::{Action, RestoreError, SavedVm, Vm};
use serde_json::{Value, json};

use crate::overlays::{empty_disk, start};
use crate::saved_disks::{DISK, change, content, save, temporary};
use crate::snapshots::Directory;

/// The size of a piece.
const PIECE_SIZE: u64 = 4096;

/// The names of the served images, in the order of their connections.
type Names = Arc<Mutex<Vec<String>>>;

/// Serves the files in `store` at `socket` until the end of the test process. Each connection has a
/// cache file of its own, because it always requests all pieces that it needs.
fn serve(store: PathBuf, socket: &Path) -> Names {
    let listener = DiskServer::listen(socket).unwrap();
    let names = Names::default();
    let served = Arc::clone(&names);
    let caches = socket.to_owned();
    thread::spawn(move || {
        while let Ok(mut client) = listener.accept() {
            let name = client.hello().unwrap();
            let layer = File::open(store.join(&name)).unwrap();
            let size = layer.metadata().unwrap().len();
            let number = {
                let mut names = served.lock().unwrap();
                names.push(name);
                names.len()
            };
            let mut options = File::options();
            let options = options.read(true).write(true).create_new(true);
            let cache = caches.with_extension(format!("cache-{number}"));
            let cache = options.open(cache).unwrap();
            cache.set_len(size).unwrap();
            let pieces = Pieces::new(size, PIECE_SIZE).unwrap();
            client.welcome(pieces, &cache).unwrap();
            thread::spawn(move || client.answer_wants(&layer, &cache).unwrap());
        }
    });
    names
}

/// Moves the file of the disk from a snapshot to the store of the server. Returns its name.
fn store(directory: &Directory, id: SnapshotId, store: &Path) -> String {
    let name = format!("{id}/disk-{DISK}");
    let path = store.join(&name);
    fs::create_dir(path.parent().unwrap()).unwrap();
    fs::rename(directory.disk(), path).unwrap();
    name
}

/// Restores a snapshot whose disks come from the server at `socket`, if there is one.
fn restore(
    directory: &Directory,
    parents: &[&Directory],
    socket: Option<&Path>,
    overrides: Value,
) -> Result<Vm, RestoreError> {
    let parents = parents.iter().map(|parent| parent.0.clone());
    let saved = SavedVm::open(&directory.0).unwrap();
    let mut saved = saved
        .with_parents(parents.collect())
        .with_disk_server(socket.map(LayerServerSpec::new));
    let overrides = SpecOverrides::from_value(overrides).unwrap();
    saved.override_spec(&overrides).unwrap();
    // The previous VM has left its socket.
    let vsock = saved
        .spec()
        .vsock
        .as_ref()
        .and_then(|vsock| vsock.socket.as_ref());
    let _ = fs::remove_file(vsock.unwrap());
    let mut vm = saved.restore(&MemoryLoad::Lazy.into(), SavedClock::CatchUp, None)?;
    vm.act(Action::Resume).unwrap();
    Ok(vm)
}

#[test]
#[ignore = "needs a lab host"]
fn a_restored_guest_fetches_its_disk_on_demand() {
    let base = empty_disk("layers-base");
    let directory = Directory::new("layers");
    let at = |name: &str| directory.0.join(name);
    let (overlays, images) = (at("overlays"), at("images"));
    fs::create_dir(&overlays).unwrap();
    fs::create_dir(&images).unwrap();
    let vsock = at("vsock");
    let mut vm = start(temporary(base.path(), &overlays, &vsock));
    change(&vsock, "first__");
    let (first, first_id, _) = save(&mut vm, "layers-first", None);
    change(&vsock, "second_");
    let (second, second_id, contents) = save(&mut vm, "layers-second", Some(first_id));
    assert_eq!(contents, DiskContents::Changes);
    drop(vm);
    let expected = [(&first, first_id), (&second, second_id)];
    let expected = expected.map(|(snapshot, id)| store(snapshot, id, &images));

    let error = restore(&second, &[&first], None, json!({})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::DiskNotOpened, "{error}");
    let socket = at("server");
    let error = restore(&second, &[&first], Some(&socket), json!({})).unwrap_err();
    assert_eq!(error.code(), ErrorCode::DiskNotServed, "{error}");

    let names = serve(images.clone(), &socket);
    let mut vm = restore(&second, &[&first], Some(&socket), json!({})).unwrap();
    assert_eq!(content(&vsock), "second_");
    assert_eq!(*names.lock().unwrap(), expected);
    let layers = expected.each_ref().map(|name| socket.join(name));
    assert_eq!(vm.spec().disks[1].layers, layers);

    // The next snapshot contains only the new writes, and refers to the served layers.
    change(&vsock, "third__");
    let (third, _, contents) = save(&mut vm, "layers-third", None);
    assert_eq!(contents, DiskContents::Full);
    drop(vm);
    let vm = restore(&third, &[], None, json!({})).unwrap();
    assert_eq!(content(&vsock), "third__");
    drop(vm);

    // The server can have moved.
    let moved = at("moved");
    serve(images, &moved);
    let overrides = json!({ "disks": { DISK: { "layer_server": { "socket": moved } } } });
    let vm = restore(&third, &[], None, overrides).unwrap();
    assert_eq!(content(&vsock), "third__");
    assert!(vm.spec().disks[1].layers[0].starts_with(&moved));
}
