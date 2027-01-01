//! Tests of images.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::channel;
use std::thread;
use std::time::{Duration, Instant};
use std::{env, process};

use kiln_test_files::unused_path;

use super::*;

/// A file of 4 KiB, which is removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let path = unused_path("image-test");
        fs::write(&path, [7; 4096]).unwrap();
        Self(path)
    }

    fn open(&self, access: ImageAccess) -> Result<Image, ImageError> {
        Image::open(&self.0, access)
    }

    /// Returns the image in a passed file, which the flushes of the guest and the VMM share.
    fn pass(&self) -> Image {
        let file = File::options().read(true).write(true).open(&self.0);
        Image::from_file(file.unwrap(), ImageAccess::ReadWrite, WhenInUse::Refuse).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn an_image_has_one_writer_or_several_readers() {
    let scratch = Scratch::new();
    let readers = [(); 2].map(|()| scratch.open(ImageAccess::ReadOnly).unwrap());
    let refused = scratch.open(ImageAccess::ReadWrite).unwrap_err();
    assert!(matches!(refused, ImageError::InUse), "{refused}");
    drop(readers);
    let writer = scratch.open(ImageAccess::ReadWrite).unwrap();
    let refused = scratch.open(ImageAccess::ReadOnly).unwrap_err();
    assert!(matches!(refused, ImageError::InUse), "{refused}");
    writer.unlock().unwrap();
    scratch.open(ImageAccess::ReadOnly).unwrap();
}

#[test]
fn a_successor_can_use_an_image_like_its_predecessor() {
    let scratch = Scratch::new();
    let writer = scratch.open(ImageAccess::ReadWrite).unwrap();
    writer.unlock_for_successor().unwrap();
    drop(scratch.open(ImageAccess::ReadWrite).unwrap());
    writer.lock_again().unwrap();
    let refused = scratch.open(ImageAccess::ReadOnly).unwrap_err();
    assert!(matches!(refused, ImageError::InUse), "{refused}");
    drop(writer);
    // A fork of the predecessor still reads the image.
    let reader = scratch.open(ImageAccess::ReadOnly).unwrap();
    let of_fork = reader.share().unwrap();
    reader.unlock_for_successor().unwrap();
    drop(reader);
    scratch.open(ImageAccess::ReadOnly).unwrap();
    let refused = scratch.open(ImageAccess::ReadWrite).unwrap_err();
    assert!(matches!(refused, ImageError::InUse), "{refused}");
    drop(of_fork);
}

#[test]
fn a_shared_image_stays_locked_until_the_last_user_closes_it() {
    let scratch = Scratch::new();
    let image = scratch.open(ImageAccess::ReadOnly).unwrap();
    let shared = image.share().unwrap();
    assert_eq!(shared.access(), ImageAccess::ReadOnly);
    drop(image);
    assert!(scratch.open(ImageAccess::ReadWrite).is_err());
    drop(shared);
    scratch.open(ImageAccess::ReadWrite).unwrap();
}

/// Another process can replace the file between the two opens.
#[test]
fn a_replaced_file_is_not_the_same() {
    let scratch = Scratch::new();
    let [one, other] = [(); 2].map(|()| File::open(&scratch.0).unwrap());
    check_same(&one, &other).unwrap();
    fs::remove_file(&scratch.0).unwrap();
    fs::write(&scratch.0, [7; 4096]).unwrap();
    let new = File::open(&scratch.0).unwrap();
    let refused = check_same(&one, &new).unwrap_err();
    assert!(matches!(refused, ImageError::InUse), "{refused}");
}

/// The claim of a block device is an open file. A locked file shows whether it is still open.
#[test]
fn a_claim_ends_with_the_image_unless_it_is_kept() {
    let (scratch, device) = (Scratch::new(), Scratch::new());
    let is_claimed = || File::open(&device.0).unwrap().try_lock().is_err();
    let claimed = || {
        let claim = File::open(&device.0).unwrap();
        claim.try_lock().unwrap();
        let mut image = scratch.open(ImageAccess::ReadWrite).unwrap();
        image.claim = Some(claim);
        assert!(is_claimed());
        image
    };
    drop(claimed());
    assert!(!is_claimed());

    let mut image = claimed();
    image.release_claim();
    assert!(!is_claimed());
    drop(image);

    let mut image = claimed();
    image.keep_claimed();
    drop(image);
    assert!(is_claimed());
}

#[test]
fn only_a_writable_image_has_a_descriptor_for_syncs() {
    let scratch = Scratch::new();
    let image = scratch.open(ImageAccess::ReadOnly).unwrap();
    assert!(image.synced_file().is_none());
    drop(image);
    let image = scratch.open(ImageAccess::ReadWrite).unwrap();
    let synced = image.synced_file().unwrap();
    // The position belongs to the open file, so this is another one.
    let mut position = image.file();
    position.seek(SeekFrom::Start(7)).unwrap();
    let position = synced.sync_with(|mut file| {
        assert_eq!(file.stream_position()?, 0);
        Ok(())
    });
    position.unwrap();
}

#[test]
fn a_failed_sync_is_remembered() {
    let scratch = Scratch::new();
    let opened = || scratch.open(ImageAccess::ReadWrite).unwrap();
    let passed = || scratch.pass();
    // The flushes of the guest use the same open file only if it was passed.
    let images: [(&dyn Fn() -> Image, bool); 2] = [(&opened, false), (&passed, true)];
    for (open, is_flush_affected) in images {
        let image = open();
        let synced = image.synced_file().unwrap();
        synced.sync_with(kiln_file_sync::sync_all).unwrap();
        assert_eq!(image.check_flush(None).unwrap(), FlushState::Durable);
        let lost = synced.sync_with(|_| Err(io::Error::from_raw_os_error(libc::EIO)));
        assert_eq!(lost.unwrap_err().raw_os_error(), Some(libc::EIO));
        // The host reports the lost data only once, so another sync would succeed.
        synced.sync_with(kiln_file_sync::sync_all).unwrap_err();
        assert_eq!(image.check_flush(None).is_err(), is_flush_affected);
        // Another process or device can share the image.
        let shared = image.share().unwrap();
        shared
            .synced_file()
            .unwrap()
            .sync_with(kiln_file_sync::sync_all)
            .unwrap_err();
    }
}

/// The host may report lost data only to the guest, which shares a passed file with the VMM.
#[test]
fn a_failed_flush_is_remembered_for_the_vmm() {
    let scratch = Scratch::new();
    let image = scratch.pass();
    image.check_syncs().unwrap();
    let lost = image.flush_with(|_| Err(io::Error::from_raw_os_error(libc::EIO)));
    lost.unwrap_err();
    image.check_syncs().unwrap_err();
    let synced = image.synced_file().unwrap();
    synced.sync_with(|_| Ok(())).unwrap_err();
    // The guest has learned of the failure.
    image.flush_with(|_| Ok(())).unwrap();
}

/// Each of the two syncs can consume the error of the other.
#[test]
fn a_flush_and_a_sync_at_the_same_time_both_report_lost_data() {
    let scratch = Scratch::new();
    let error = || Err(io::Error::from_raw_os_error(libc::EIO));

    let image = scratch.pass();
    let synced = image.synced_file().unwrap();
    let lost = synced.sync_with(|_| {
        assert_eq!(image.check_flush(None).unwrap(), FlushState::Unconfirmed);
        error()
    });
    lost.unwrap_err();
    image.flush_with(|_| Ok(())).unwrap_err();
    drop(image);

    let image = scratch.pass();
    let synced = image.synced_file().unwrap();
    let synced = synced.sync_with(|_| {
        image.note_failed_flush();
        Ok(())
    });
    synced.unwrap_err();
}

/// A repeated sync would only add to the load of the storage.
#[test]
fn a_flush_waits_for_the_end_of_a_sync_without_another_one() {
    let scratch = Scratch::new();
    for is_lost in [false, true] {
        let image = scratch.pass();
        let synced = image.synced_file().unwrap();
        let wakeup = Arc::new(Event::new().unwrap());
        let flush_count = AtomicUsize::new(0);
        let (has_flushed, flushed) = channel();
        let has_flushed = &has_flushed;
        thread::scope(|scope| {
            let (mut flush, mut states, mut is_early) = (None, Vec::new(), true);
            let result = synced.sync_with(|_| {
                flush = Some(scope.spawn(|| {
                    image.flush_with(|_| {
                        flush_count.fetch_add(1, Ordering::Relaxed);
                        has_flushed.send(()).unwrap();
                        Ok(())
                    })
                }));
                flushed.recv().unwrap();
                for _ in 0..2 {
                    states.push(image.check_flush(Some(&wakeup)).unwrap());
                }
                is_early = wakeup.take();
                if is_lost {
                    return Err(io::Error::from_raw_os_error(libc::EIO));
                }
                Ok(())
            });
            assert_eq!(result.is_err(), is_lost);
            assert_eq!(states, [FlushState::Unconfirmed; 2]);
            assert!(!is_early);
            assert!(wakeup.take());
            assert_eq!(image.check_flush(Some(&wakeup)).is_err(), is_lost);
            assert_eq!(flush.unwrap().join().unwrap().is_err(), is_lost);
        });
        assert_eq!(flush_count.into_inner(), 1);
    }
}

#[test]
fn an_image_that_is_released_shortly_afterwards_can_be_opened() {
    let scratch = Scratch::new();
    let former = scratch.open(ImageAccess::ReadWrite).unwrap();
    let leaving = thread::spawn(move || {
        thread::sleep(Duration::from_millis(50));
        drop(former);
    });
    scratch.open(ImageAccess::ReadWrite).unwrap();
    leaving.join().unwrap();
}

#[test]
fn a_file_without_content_or_of_another_type_is_refused() {
    let scratch = Scratch::new();
    let image = scratch.open(ImageAccess::ReadWrite).unwrap();
    assert_eq!(image.place(), ImagePlace::File);
    assert_eq!(image.size().unwrap(), ByteSize::from_kib(4));
    image.file().set_len(0).unwrap();
    drop(image);
    let refused = scratch.open(ImageAccess::ReadOnly).unwrap_err();
    assert!(matches!(refused, ImageError::Empty), "{refused}");
    for path in [env::temp_dir(), PathBuf::from("/dev/null")] {
        let refused = Image::open(&path, ImageAccess::ReadOnly).unwrap_err();
        assert!(matches!(refused, ImageError::WrongFileType), "{refused}");
    }
}

#[test]
fn the_access_mode_of_a_passed_file_is_checked() {
    let scratch = Scratch::new();
    let open = |options: &mut OpenOptions, access| {
        Image::from_file(options.open(&scratch.0).unwrap(), access, WhenInUse::Refuse)
    };
    let read = OpenOptions::new().read(true).clone();
    for (mut options, access) in [
        (read.clone(), ImageAccess::ReadWrite),
        (read.clone().append(true).clone(), ImageAccess::ReadWrite),
        (
            OpenOptions::new().write(true).clone(),
            ImageAccess::ReadOnly,
        ),
    ] {
        let refused = open(&mut options, access).unwrap_err();
        assert!(matches!(refused, ImageError::WrongAccess), "{refused}");
    }
    #[cfg(target_os = "linux")]
    {
        // `OpenOptions` would ignore `O_PATH`, because `O_ACCMODE` of musl contains it.
        let location = rustix::fs::open(&scratch.0, OFlags::PATH, rustix::fs::Mode::empty());
        let location = File::from(location.unwrap());
        let refused = Image::from_file(location, ImageAccess::ReadOnly, WhenInUse::Refuse);
        let refused = refused.unwrap_err();
        assert!(matches!(refused, ImageError::WrongAccess), "{refused}");
    }
    drop(open(&mut read.clone(), ImageAccess::ReadOnly).unwrap());

    // The file is locked, like a file that Kiln has opened.
    let _image = open(read.clone().write(true), ImageAccess::ReadWrite).unwrap();
    // A busy host can delay any attempt, but not all of them.
    let is_immediate = |_| {
        let started = Instant::now();
        let refused = open(read.clone().write(true), ImageAccess::ReadWrite).unwrap_err();
        assert!(matches!(refused, ImageError::InUse), "{refused}");
        started.elapsed() < Duration::from_millis(400)
    };
    assert!((0..10).any(is_immediate));
}

/// Returns a file with `O_DIRECT` outside a tmpfs, or nothing if the host has no suitable file
/// system.
fn open_directly(size: usize, access: ImageAccess) -> Option<Result<Image, ImageError>> {
    let path = PathBuf::from(format!(
        "/var/tmp/kiln-direct-image-test-{}-{size}",
        process::id()
    ));
    fs::write(&path, vec![7; size]).unwrap();
    let opened = Image::open_with(&path, access, PageCache::Bypassed);
    fs::remove_file(&path).unwrap();
    match opened {
        Err(ImageError::DirectIo(AlignmentError::NotSupported | AlignmentError::InMemory)) => {
            eprintln!("skipped, because /var/tmp does not support direct I/O");
            None
        }
        opened => Some(opened),
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_image_bypasses_the_page_cache_on_request() {
    let scratch = Scratch::new();
    assert_eq!(
        scratch.open(ImageAccess::ReadOnly).unwrap().alignment(),
        None
    );
    let Some(image) = open_directly(8192, ImageAccess::ReadWrite) else {
        return;
    };
    let image = image.unwrap();
    assert!(fcntl_getfl(image.file()).unwrap().contains(OFlags::DIRECT));
    let alignment = image.alignment().unwrap();
    assert!(alignment.divides(4096));
    assert_eq!(image.share().unwrap().alignment(), Some(alignment));
    // Another process does not know the alignment, but it knows the flag.
    let passed = image.file().try_clone().unwrap();
    let passed = Image::from_file(passed, ImageAccess::ReadWrite, WhenInUse::Refuse).unwrap();
    assert_eq!(passed.alignment(), Some(Alignment::MAX));
}

#[test]
fn a_writable_image_with_direct_io_has_whole_blocks() {
    let Some(refused) = open_directly(4097, ImageAccess::ReadWrite) else {
        return;
    };
    let error = refused.unwrap_err();
    assert!(matches!(error, ImageError::PartialBlock { .. }), "{error}");
    open_directly(4097, ImageAccess::ReadOnly).unwrap().unwrap();
}

#[test]
fn an_image_in_memory_cannot_bypass_the_page_cache() {
    let path = PathBuf::from(format!("/dev/shm/kiln-image-test-{}", process::id()));
    if fs::write(&path, [7; 4096]).is_err() {
        return;
    }
    let error = Image::open_with(&path, ImageAccess::ReadOnly, PageCache::Bypassed).unwrap_err();
    fs::remove_file(&path).unwrap();
    // Linux before version 6.6 refuses the flag for a tmpfs.
    let is_expected = matches!(
        error,
        ImageError::DirectIo(AlignmentError::InMemory | AlignmentError::NotSupported)
    );
    assert!(is_expected, "{error}");
}
