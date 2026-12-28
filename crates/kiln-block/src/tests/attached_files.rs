//! Tests of requests whose data is in an attached file, such as the image of a pmem device.

use std::os::unix::fs::MetadataExt;

use kiln_memory::{FileAccess, FileToAttach};
use rustix::fs::{MemfdFlags, memfd_create};

use super::*;

/// Returns whether this process has mapped a file.
fn is_mapped(file: &File) -> bool {
    let inode = file.metadata().unwrap().ino().to_string();
    let maps = fs::read_to_string("/proc/self/maps").unwrap();
    maps.lines()
        .any(|line| line.split_whitespace().nth(4) == Some(&inode))
}

/// The buffers of a request stay in its slot, which can be unused for a long time.
#[test]
fn an_idle_disk_does_not_keep_a_detached_file_mapped() {
    for method in METHODS {
        let image = Image::with_method(*method);
        let mut guest = image.start(ImageAccess::ReadWrite, FEATURE_FLUSH);
        let file = File::from(memfd_create("kiln-test", MemfdFlags::CLOEXEC).unwrap());
        file.set_len(2 << 20).unwrap();
        let attached = guest.memory.attach_files(&[FileToAttach {
            file: &file,
            size: ByteSize::from_mib(2),
            access: FileAccess::ReadWrite,
            start: None,
        }]);
        let attached = attached.unwrap().remove(0);
        let data = attached.range().start.as_u64();

        guest.write(
            DATA,
            &[READ.to_le_bytes(), [0; 4], [3, 0, 0, 0], [0; 4]].concat(),
        );
        guest.ask(0, &[(DATA, 16)], &[(data, 512), (DATA + 0xfff, 1)]);
        assert_eq!(guest.answers(0, 1)[0].1, 513);
        let mut content = [0; SECTOR];
        file.read_exact_at(&mut content, 0).unwrap();
        assert_eq!(content, [3; SECTOR]);

        guest.memory.detach_file(&attached);
        assert!(is_mapped(&file));
        drop(attached);
        assert!(!is_mapped(&file), "{method:?}");
        // The disk still serves the guest.
        assert_eq!(ask(&mut guest, READ, 4, 0, 512), (DONE, 513));
    }
}
