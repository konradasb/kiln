//! Tests of the store. The images are converted in this process.

mod layers;

use std::fs::TryLockError;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::thread;

use kiln_oci_image::verification::{ArchiveWriter, Header, MemoryImage};
use kiln_oci_image::{Architecture, DiskSettings, write_disk};
use kiln_test_files::TestDirectory;

use super::disk_lock::{claim, open_read_only_file_for_writing};
use super::*;

/// A store in a directory for the test.
struct TestStore(
    ImageStore,
    #[expect(dead_code, reason = "removes the files on drop")] TestDirectory,
);

impl TestStore {
    /// Creates a store in a new directory, which does not exist yet.
    fn new() -> Self {
        let directory = TestDirectory::new("image-store");
        Self(ImageStore::new(directory.join("images")), directory)
    }

    /// Adds an image with names.
    fn add(&self, content: &str, names: &[&str]) -> Result<StoredImage, StoreError> {
        let (parts, image) = image(content);
        self.0.add(&image, &references(names), &|| true, |disk| {
            write(&parts, &image, disk)
        })
    }

    /// Returns the names of all images.
    fn names(&self) -> Vec<String> {
        let images = self.0.images().unwrap().into_iter();
        let names = images.flat_map(|image| image.names);
        names.map(|name| name.familiar()).collect()
    }

    /// Returns the names of all files except those for locks.
    fn files(&self) -> Vec<String> {
        let mut files = self.0.entries().unwrap();
        files.retain(|name| !name.starts_with("lock"));
        files.sort();
        files
    }
}

/// Returns an image with one file.
fn image(content: &str) -> (MemoryImage, Image) {
    let mut writer = ArchiveWriter::default();
    let header = Header {
        path: b"file",
        ..Header::default()
    };
    writer.add(&header, content.as_bytes());
    let parts = MemoryImage::new(&[writer.finish()]);
    let image = Image::from_manifest(&parts.manifest, &parts, Architecture::HOST).unwrap();
    (parts, image)
}

/// Writes the disk of an image.
fn write(parts: &MemoryImage, image: &Image, disk: &File) -> Result<(), StoreError> {
    let settings = DiskSettings {
        free_space: ByteSize::from_mib(1),
        ..DiskSettings::default()
    };
    write_disk(image, image.open_layers(parts)?, disk, settings)?;
    Ok(())
}

/// Returns names.
fn references(names: &[&str]) -> Vec<ImageReference> {
    names.iter().map(|name| name.parse().unwrap()).collect()
}

/// Returns that no VM uses a disk.
#[expect(clippy::unnecessary_wraps, reason = "the search for a user can fail")]
fn unused(_: &Path) -> Result<Option<String>, StoreError> {
    Ok(None)
}

#[test]
fn an_image_is_found_by_its_names_and_its_digest() {
    let store = TestStore::new();
    assert_eq!(store.names(), [""; 0]);
    let error = store.0.find("one").unwrap_err();
    assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");

    let one = store.add("one", &["one", "same:1"]).unwrap();
    let two = store.add("two", &["two"]).unwrap();
    store.add("three", &[]).unwrap();
    assert_eq!(store.names(), ["one:latest", "same:1", "two:latest"]);
    let digest = one.digest.to_string();
    let digits = one.digest.digits();
    let names = [
        "one",
        "docker.io/library/same:1",
        &digest,
        &digits,
        &digits[..12],
        &digest[..19],
    ];
    for name in names {
        assert_eq!(store.0.find(name).unwrap().disk, one.disk, "{name}");
    }
    let error = store.0.find("same").unwrap_err();
    assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
    for ambiguous in ["", "sha256:"] {
        let error = store.0.find(ambiguous).unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
    }

    let metadata = fs::metadata(&one.disk).unwrap();
    assert_eq!(metadata.permissions().mode() & 0o777, 0o444);
    assert_eq!(metadata.len(), one.size.as_u64());
    assert!(one.storage < one.size && one.storage.as_u64() > 0);

    // This text is also a tag of a repository with the name `sha256`.
    store.add("two", &[&digest]).unwrap();
    assert_eq!(store.0.find(&digest).unwrap().disk, one.disk);

    // A name moves to a new image.
    store.add("two", &["one"]).unwrap();
    assert_eq!(store.0.find("one").unwrap().disk, two.disk);
    assert_eq!(store.0.find("same:1").unwrap().disk, one.disk);
}

#[test]
fn the_start_of_several_digests_is_ambiguous() {
    let store = TestStore::new();
    for number in 0..17 {
        store.add(&number.to_string(), &[]).unwrap();
    }
    // Two of 17 digests start with the same digit.
    let digits = (0..16).map(|digit| format!("{digit:x}"));
    let errors = digits.filter_map(|digit| store.0.find(&digit).err());
    assert!(
        errors
            .into_iter()
            .any(|error| matches!(error, StoreError::Ambiguous(_)))
    );
}

#[test]
fn an_image_is_removed_with_its_last_name() {
    let store = TestStore::new();
    let error = store.0.remove("one", unused).unwrap_err();
    assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
    let one = store.add("one", &["one", "same"]).unwrap();
    store.add("two", &["two", "second"]).unwrap();

    assert_eq!(store.0.remove("one", unused).unwrap(), Removed::Name);
    assert!(one.disk.exists());
    assert_eq!(store.0.remove("same", unused).unwrap(), Removed::Image);
    assert!(!one.disk.exists());
    assert_eq!(store.names(), ["second:latest", "two:latest"]);

    // The next import of the same content does not bring the names back.
    store.add("one", &[]).unwrap();
    assert_eq!(store.names(), ["second:latest", "two:latest"]);
    let digest = one.digest.to_string();
    assert_eq!(store.0.remove(&digest, unused).unwrap(), Removed::Image);

    // A digest means the image, and not one of its names.
    let digest = store.0.find("two").unwrap().digest.to_string();
    assert_eq!(store.0.remove(&digest, unused).unwrap(), Removed::Image);
    assert_eq!(store.files(), ["names.json"]);
}

/// On a full disk, the names can only be written after the disk of the image is removed.
#[test]
fn an_image_is_removed_although_the_names_cannot_be_written() {
    let store = TestStore::new();
    let image = store.add("one", &["one"]).unwrap();
    let obstacle = store.0.directory.join("names.new");
    fs::create_dir(&obstacle).unwrap();
    let error = store.0.remove("one", unused).unwrap_err();
    assert!(matches!(error, StoreError::Files { .. }), "{error:?}");
    assert!(!image.disk.exists());
    fs::remove_dir(obstacle).unwrap();
    let error = store.0.find("one").unwrap_err();
    assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
}

#[test]
fn a_damaged_image_can_be_removed() {
    let store = TestStore::new();
    let digest = store.add("one", &[]).unwrap().digest.to_string();
    for name in ["one", &digest, &digest[7..19]] {
        let image = store.add("one", &["one"]).unwrap();
        fs::write(image.disk.with_extension("json"), "").unwrap();
        let error = store.0.find(name).unwrap_err();
        assert!(matches!(error, StoreError::NotFound(_)), "{error:?}");
        assert_eq!(store.0.remove(name, unused).unwrap(), Removed::Image);
        assert_eq!(store.files(), ["names.json"]);
    }
}

#[test]
fn an_image_is_removed_with_its_disks_in_all_formats() {
    let store = TestStore::new();
    let image = store.add("one", &["one"]).unwrap();
    for extension in ["ext4", "json"] {
        let file = image.disk.with_extension(extension);
        let name = file
            .to_str()
            .unwrap()
            .replace(&format!("-v{FORMAT_VERSION}."), "-v0.");
        fs::copy(&file, name).unwrap();
    }
    assert_eq!(store.names(), ["one:latest", "one:latest"]);
    store.0.remove(&image.digest.to_string(), unused).unwrap();
    assert_eq!(store.files(), ["names.json"]);
}

#[test]
fn unfinished_documents_do_not_remain() {
    let store = TestStore::new();
    let image = store.add("one", &["one"]).unwrap();
    // A killed command leaves its document until the next import.
    let abandoned = store.0.directory.join("names.new");
    fs::write(&abandoned, "{").unwrap();
    drop(store.0.partial_file().unwrap());
    assert!(!abandoned.exists());
    // The document cannot replace a directory.
    let record = image.disk.with_extension("directory");
    fs::create_dir(&record).unwrap();
    write_document(&record, &0).unwrap_err();
    assert!(!record.with_extension(UNFINISHED).exists());
}

#[test]
fn an_image_in_use_is_not_removed() {
    let store = TestStore::new();
    let image = store.add("one", &["one"]).unwrap();
    let user = |path: &Path| {
        let user = (path == image.disk).then(|| "a test".to_owned());
        Ok::<_, StoreError>(user)
    };
    let error = store.0.remove("one", user).unwrap_err();
    assert!(
        matches!(&error, StoreError::InUse { user, .. } if user == "a test"),
        "{error:?}"
    );

    // A running VM has this lock, also that of another user.
    let disk = File::open(&image.disk).unwrap();
    disk.lock_shared().unwrap();
    let error = store.0.remove("one", unused).unwrap_err();
    assert!(matches!(error, StoreError::InUse { .. }), "{error:?}");
    drop(disk);
    assert_eq!(store.0.remove("one", unused).unwrap(), Removed::Image);
}

/// Otherwise, a VM could be created and stopped after the search, and lose its disk.
#[test]
fn users_are_searched_after_the_disk_is_locked() {
    let store = TestStore::new();
    store.add("one", &["one"]).unwrap();
    let user = |path: &Path| {
        let locked = File::open(path).unwrap().try_lock_shared();
        assert!(matches!(locked, Err(TryLockError::WouldBlock)));
        Ok::<_, StoreError>(None)
    };
    assert_eq!(store.0.remove("one", user).unwrap(), Removed::Image);
}

#[test]
fn an_image_for_a_new_vm_is_not_removed() {
    let store = TestStore::new();
    let image = store.add("one", &["one"]).unwrap();
    let locks = [(); 2].map(|()| store.0.lock(&image).unwrap().unwrap());
    let error = store.0.remove("one", unused).unwrap_err();
    assert!(matches!(error, StoreError::InUse { .. }), "{error:?}");
    drop(locks);

    // A removal that fails for another reason only delays the lock.
    let removal = claim(&image.disk).unwrap().unwrap();
    thread::scope(|scope| {
        let lock = scope.spawn(|| store.0.lock(&image).unwrap());
        thread::sleep(std::time::Duration::from_millis(50));
        drop(removal);
        assert!(lock.join().unwrap().is_some());
    });

    store.0.remove("one", unused).unwrap();
    assert!(store.0.lock(&image).unwrap().is_none());
}

#[test]
fn damaged_names_are_reported_before_the_conversion() {
    let store = TestStore::new();
    store.add("one", &["one"]).unwrap();
    let names = store.0.directory.join("names.json");
    for content in ["", "{\"docker.io/library/one:latest\": \"sha"] {
        fs::write(&names, content).unwrap();
        let (_, image) = image("two");
        let result = store
            .0
            .add(&image, &[], &|| true, |_| panic!("the names are damaged"));
        let errors = [
            result.unwrap_err(),
            store.0.find("one").unwrap_err(),
            store.0.remove("one", unused).unwrap_err(),
        ];
        for error in errors {
            assert!(matches!(error, StoreError::Names { .. }), "{error:?}");
            assert!(error.fix().is_some());
        }
    }
    // The fix leads to the original state.
    fs::remove_file(names).unwrap();
    store.add("one", &["one"]).unwrap();
    assert_eq!(store.names(), ["one:latest"]);
}

#[test]
fn a_failed_conversion_leaves_no_files() {
    let store = TestStore::new();
    let (_, image) = image("one");
    let fail = |disk: &File| {
        (&*disk).write_all(b"a part").unwrap();
        Err(StoreError::NotWritten("the disk is full".to_owned()))
    };
    let error = store.0.add(&image, &references(&["one"]), &|| true, fail);
    assert!(matches!(error, Err(StoreError::NotWritten(_))), "{error:?}");
    assert_eq!(store.files(), [""; 0]);
}

#[test]
fn several_commands_convert_an_image_once() {
    let store = TestStore::new();
    let count = AtomicU32::new(0);
    let names: Vec<_> = (0..8).map(|number| format!("name:{number}")).collect();
    let (parts, image) = image("one");
    thread::scope(|scope| {
        for name in &names {
            scope.spawn(|| {
                let add = |disk: &File| {
                    count.fetch_add(1, Ordering::Relaxed);
                    thread::sleep(std::time::Duration::from_millis(100));
                    write(&parts, &image, disk)
                };
                store
                    .0
                    .add(&image, &references(&[name]), &|| true, add)
                    .unwrap();
            });
        }
    });
    assert_eq!(count.into_inner(), 1);
    assert_eq!(store.names(), names);
}

/// The removal takes effect before or after the import, which succeeds in both cases.
#[test]
fn a_removal_does_not_disturb_an_import_of_the_same_image() {
    let store = TestStore::new();
    store.add("one", &["one"]).unwrap();
    let is_done = AtomicBool::new(false);
    thread::scope(|scope| {
        scope.spawn(|| {
            while !is_done.load(Ordering::Relaxed) {
                let removed = store.0.remove("one", unused);
                assert!(
                    matches!(removed, Ok(_) | Err(StoreError::NotFound(_))),
                    "{removed:?}"
                );
            }
        });
        let results: Vec<_> = (0..100).map(|_| store.add("one", &["one"])).collect();
        is_done.store(true, Ordering::Relaxed);
        for result in results {
            assert_eq!(result.unwrap().names, references(&["one"]));
        }
    });
}

#[test]
fn the_wait_for_another_command_can_be_cancelled() {
    let store = TestStore::new();
    let (parts, image) = image("one");
    let add_again = || {
        let result = store.0.add(&image, &[], &|| false, |_| {
            panic!("this is the wrong command")
        });
        assert!(matches!(result, Err(StoreError::Cancelled)), "{result:?}");
    };
    let add = |disk: &File| {
        add_again();
        write(&parts, &image, disk)
    };
    store.0.add(&image, &[], &|| true, add).unwrap();
}

#[test]
fn files_of_killed_commands_are_removed() {
    let store = TestStore::new();
    let one = store.add("one", &["one"]).unwrap();
    let abandoned = store.0.directory.join("partial-1-1000");
    fs::write(&abandoned, "content").unwrap();
    let in_use = store.0.partial_file().unwrap();
    assert!(!abandoned.exists());
    // A command was killed between the record and the disk.
    let record = one.disk.with_extension("json");
    fs::remove_file(&one.disk).unwrap();
    assert!(record.exists());
    // The access to this disk fails for another reason, as on a lost network share.
    std::os::unix::fs::symlink(&one.disk, &one.disk).unwrap();
    drop(store.0.partial_file().unwrap());
    assert!(record.exists());
    fs::remove_file(&one.disk).unwrap();
    store.add("two", &["two"]).unwrap();
    assert!(!record.exists());
    assert!(in_use.path.exists());
    assert_eq!(store.names(), ["two:latest"]);
}

#[test]
fn files_of_the_user_stay() {
    let store = TestStore::new();
    store.add("one", &["one"]).unwrap();
    let directory = &store.0.directory;
    let files = [
        "nginx.conf.new",
        "partial-results.csv",
        "partial-1-a",
        "new",
    ];
    for name in files {
        fs::write(directory.join(name), "content").unwrap();
    }
    let directories = ["site.new", "partial-1-2"];
    for name in directories {
        fs::create_dir(directory.join(name)).unwrap();
    }
    drop(store.0.partial_file().unwrap());
    store.0.remove("missing", unused).unwrap_err();
    store.0.remove("one", unused).unwrap();
    for name in files.iter().chain(&directories) {
        assert!(directory.join(name).exists(), "{name}");
    }
}

#[test]
fn a_disk_in_an_older_format_is_not_current() {
    let store = TestStore::new();
    let image = store.add("one", &["one"]).unwrap();
    assert!(store.0.has_current_disk(image.digest));
    let current = format!("-v{FORMAT_VERSION}.");
    for extension in ["ext4", "json"] {
        let file = image.disk.with_extension(extension);
        let old = file.to_str().unwrap().replace(&current, "-v0.");
        fs::rename(&file, old).unwrap();
    }
    assert!(!store.0.has_current_disk(image.digest));
    // The disk is still usable.
    assert_eq!(store.0.find("one").unwrap().digest, image.digest);
}

#[test]
fn a_read_only_disk_can_be_locked_through_a_writable_file() {
    let store = TestStore::new();
    let image = store.add("one", &["one"]).unwrap();
    let file = open_read_only_file_for_writing(&image.disk).unwrap();
    let flags = rustix::fs::fcntl_getfl(&file).unwrap();
    assert!(flags.contains(rustix::fs::OFlags::RDWR));
    let mode = fs::metadata(&image.disk).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o444);
}

#[test]
fn files_that_the_user_has_removed_are_created_again() {
    let store = TestStore::new();
    let image = store.add("one", &["one"]).unwrap();
    let content = fs::read(&image.disk).unwrap();
    let damages: [&dyn Fn(); 5] = [
        &|| fs::remove_file(&image.disk).unwrap(),
        &|| fs::remove_file(image.disk.with_extension("json")).unwrap(),
        &|| {
            fs::set_permissions(&image.disk, Permissions::from_mode(0o600)).unwrap();
            File::options()
                .write(true)
                .open(&image.disk)
                .unwrap()
                .set_len(10)
                .unwrap();
        },
        &|| fs::remove_file(store.0.directory.join("lock")).unwrap(),
        &|| fs::remove_dir_all(&store.0.directory).unwrap(),
    ];
    for damage in damages {
        damage();
        assert_eq!(store.add("one", &["one"]).unwrap().disk, image.disk);
        assert!(fs::read(&image.disk).unwrap() == content);
        assert_eq!(store.names(), ["one:latest"]);
    }

    // The directory disappears during a conversion.
    let (parts, image) = super::tests::image("two");
    let result = store.0.add(&image, &[], &|| true, |disk| {
        fs::remove_dir_all(&store.0.directory).unwrap();
        write(&parts, &image, disk)
    });
    assert!(
        matches!(result, Err(StoreError::Files { .. })),
        "{result:?}"
    );
}

#[test]
fn files_of_vms_lead_to_their_store() {
    let store = ImageStore::new("/images".into());
    assert_eq!(
        ImageStore::of_vm_directory(&store.vm_directory()),
        Some(store)
    );
    for other in ["/images", "/images/vms/web", "images/vms", "/"] {
        assert_eq!(ImageStore::of_vm_directory(Path::new(other)), None);
    }
    let digits = "0".repeat(64);
    let disk = format!("/images/sha256-{digits}-v1.ext4");
    assert!(ImageStore::is_disk_name(Path::new(&disk)));
    for other in ["root.ext4", "sha256-0-v1.ext4", ".."] {
        assert!(!ImageStore::is_disk_name(Path::new(other)));
    }
}
