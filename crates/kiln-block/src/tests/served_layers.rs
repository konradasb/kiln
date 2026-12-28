//! Tests of layers whose file a disk server writes on demand.

use std::thread::JoinHandle;

use kiln_disk_protocol::{DiskServer, Part};

use super::overlays::{read_all, write};
use super::saved_disks::save;
use super::served_disks::start;
use super::temporary_overlays::{Directory, content_with, start_temporary};
use super::*;

/// The size of a piece in bytes. The header and the map of a layer have one piece each.
const PIECE: u64 = 4096;

/// The position of the data in a layer of a small disk, in bytes.
const DATA_START: u64 = 1 << 20;

/// The requests for the header and the map.
const METADATA: [Part; 2] = [
    Part {
        position: 0,
        size: PIECE,
    },
    Part {
        position: PIECE,
        size: PIECE,
    },
];

/// A disk server for one layer.
struct Server {
    listener: Arc<DiskServer>,
    socket: PathBuf,
    layer: PathBuf,
    cache: PathBuf,
}

impl Server {
    fn new(directory: &Directory, layer: PathBuf) -> Self {
        let socket = directory.file("socket");
        let cache = directory.file("cache");
        let size = fs::metadata(&layer).unwrap().len();
        File::create(&cache).unwrap().set_len(size).unwrap();
        Self {
            listener: Arc::new(DiskServer::listen(&socket).unwrap()),
            socket,
            layer,
            cache,
        }
    }

    /// Returns the layer for a disk.
    fn layer(&self) -> LayerFile {
        LayerFile::Served(ServerSettings {
            socket: self.socket.clone(),
            image: "first".to_owned(),
            timeout: DEADLINE,
            on_timeout: OnTimeout::FailRead,
        })
    }

    /// Serves the next connection in a thread, which returns the requested ranges after the end of
    /// the connection.
    fn serve_connection(&self) -> JoinHandle<Vec<Part>> {
        let listener = Arc::clone(&self.listener);
        let layer = File::open(&self.layer).unwrap();
        let mut options = File::options();
        let cache = options.read(true).write(true).open(&self.cache).unwrap();
        thread::spawn(move || {
            let mut client = listener.accept().unwrap();
            client.serve(&layer, &cache, PIECE).unwrap()
        })
    }
}

/// Returns a server for a snapshot of a guest that has written to sectors 1 and 200.
fn saved(image: &Image, directory: &Directory) -> Server {
    let mut guest = start_temporary(image, directory, FEATURE_FLUSH);
    write(&mut guest, 1, 0xaa);
    write(&mut guest, 200, 0xaa);
    let layer = directory.file("first");
    save(&mut guest, &layer, SnapshotBasis::ListedLayers);
    Server::new(directory, layer)
}

/// Opens the disk with these layers and a new temporary overlay.
fn open(
    image: &Image,
    directory: &Directory,
    layers: &[LayerFile],
    saved: &[LayerFile],
) -> Result<Disk, DiskError> {
    let base = image.open(ImageAccess::ReadOnly)?;
    base.with_new_overlay(directory.new_overlay(), layers, saved)
}

#[test]
fn only_the_data_that_the_guest_reads_is_fetched() {
    for method in METHODS {
        let image = Image::with_method(*method);
        let directory = Directory::new(&image);
        let server = saved(&image, &directory);
        let connection = server.serve_connection();
        let disk = open(&image, &directory, &[server.layer()], &[]).unwrap();
        let mut guest = start(disk, *method, 1);
        // The guest replaces a sector of the layer, so its piece is not needed.
        write(&mut guest, 1, 0xaa);
        assert!(read_all(&mut guest) == content_with(&[1, 200], 0xaa));
        assert!(read_all(&mut guest) == content_with(&[1, 200], 0xaa));
        drop(guest);
        let data = Part {
            position: DATA_START + 200 / 8 * PIECE,
            size: PIECE,
        };
        assert_eq!(
            connection.join().unwrap(),
            [&METADATA[..], &[data]].concat()
        );
    }
}

#[test]
fn a_snapshot_does_not_need_the_data_of_a_served_layer() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let server = saved(&image, &directory);
    let connection = server.serve_connection();
    let disk = open(&image, &directory, &[server.layer()], &[]).unwrap();
    disk.count_changes_since_restore();
    let mut guest = start(disk, IoMethod::IoUring, 1);
    write(&mut guest, 5, 0xaa);
    let second = directory.file("second");
    save(&mut guest, &second, SnapshotBasis::LastSnapshot);
    drop(guest);
    assert_eq!(connection.join().unwrap(), METADATA);

    let layers = [LayerFile::from(server.layer.clone())];
    let restored = open(&image, &directory, &layers, &[second.into()]).unwrap();
    let mut guest = start(restored, IoMethod::IoUring, 1);
    assert!(read_all(&mut guest) == content_with(&[1, 5, 200], 0xaa));
}

#[test]
fn a_fork_has_its_own_connection_for_a_layer() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let server = saved(&image, &directory);
    let first = server.serve_connection();
    let disk = open(&image, &directory, &[server.layer()], &[]).unwrap();
    let parent = start(disk, IoMethod::IoUring, 1);
    let queues = parent.stop();
    let overlay = directory.new_overlay();
    let child = parent.device.share_disk(Some(overlay)).unwrap();
    parent.resume(queues);
    let second = server.serve_connection();
    let mut child = start(child, IoMethod::IoUring, 1);
    drop(parent);
    assert_eq!(first.join().unwrap(), METADATA);
    assert!(read_all(&mut child) == content_with(&[1, 200], 0xaa));
    drop(child);
    // The child has the header and the map from its parent.
    let wanted = second.join().unwrap();
    assert_eq!(wanted.len(), 2);
    assert!(wanted.iter().all(|part| !METADATA.contains(part)));
}

#[test]
fn an_unusable_served_layer_is_refused() {
    let image = Image::new();
    let directory = Directory::new(&image);
    let server = saved(&image, &directory);
    let refuse =
        |layers: &[LayerFile], saved: &[LayerFile]| match open(&image, &directory, layers, saved)
            .unwrap_err()
        {
            DiskError::Layer { path, source } => (path, *source),
            error => panic!("the error does not name the layer: {error}"),
        };
    // The next snapshot would copy the data of this layer.
    let (path, error) = refuse(&[], &[server.layer()]);
    assert_eq!(path, server.socket.join("first"));
    assert!(matches!(error, DiskError::IncompleteLayer), "{error}");

    let base = Server {
        layer: image.0.clone(),
        ..server
    };
    let size = fs::metadata(&base.layer).unwrap().len();
    File::create(&base.cache).unwrap().set_len(size).unwrap();
    let connection = base.serve_connection();
    let (_, error) = refuse(&[base.layer()], &[]);
    assert!(matches!(error, DiskError::Overlay(_)), "{error}");
    drop(connection);

    fs::remove_file(&base.socket).unwrap();
    let (_, error) = refuse(&[base.layer()], &[]);
    assert!(matches!(error, DiskError::Server(_)), "{error}");
}
