//! Tests of what one VM can do to the others.

use std::os::unix::fs::{FileExt, PermissionsExt};

use rustix::fs::{OFlags, fcntl_getfl, fcntl_setfl};

use super::*;

#[test]
fn a_vm_cannot_change_the_cache_file() {
    let cache = cache();
    // This is the mode of a file from `memfd_create`.
    assert_eq!(
        cache.metadata().unwrap().permissions().mode() & 0o777,
        0o777
    );
    let image = Image::new(cache, settings(2), Arc::new(Numbered::default())).unwrap();
    let (_vm, file) = attach(&image);
    assert!(file.write_at(&[1], 0).is_err());
    assert!(file.set_len(0).is_err());
    // Another user cannot open the file for writing through `/proc`.
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o755);
}

#[test]
fn a_vm_cannot_change_the_file_flags_of_others() {
    let image = image(2, Numbered::default());
    let ((_first, file), (_second, other)) = (attach(&image), attach(&image));
    fcntl_setfl(&file, fcntl_getfl(&file).unwrap() | OFlags::NONBLOCK).unwrap();
    assert!(!fcntl_getfl(&other).unwrap().contains(OFlags::NONBLOCK));
}
