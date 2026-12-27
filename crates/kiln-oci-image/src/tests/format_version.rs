//! A test that the version of the format changes together with the disks.

use super::reference_tools::varied_layers;
use super::*;
use crate::{Digest, FORMAT_VERSION};

/// The store of converted images identifies a disk by the digest of its image and by the version of
/// the format. If this test fails because the disks have changed, increment the version. A change of the
/// test image also changes the disk, because its identifier comes from the digest of the manifest.
#[test]
fn the_same_version_always_gives_the_same_disk() {
    // The architecture of the host would change the digest of the image, and so the disk.
    let image = MemoryImage::for_architecture("", &varied_layers());
    let disk = image.convert(ByteSize::from_gib(1)).unwrap();
    let mut content = disk.size().to_le_bytes().to_vec();
    for (number, block) in disk.content() {
        content.extend(number.to_le_bytes());
        content.extend(block);
    }
    let actual = (FORMAT_VERSION, Digest::of(&content).to_string());
    let expected = "sha256:31c8a61d44c63dee2c2468f03eae80dab947636fa2280368dd47fab08758ed6b";
    assert_eq!(actual, (1, expected.to_owned()));
}
