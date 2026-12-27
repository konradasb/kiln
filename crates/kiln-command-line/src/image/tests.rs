//! Tests of the list of images.

use kiln_oci_image::ImageConfiguration;

use super::*;

/// Returns an image with names.
fn image(names: &[&str], content: &str, storage: u64) -> StoredImage {
    StoredImage {
        digest: Digest::of(content.as_bytes()),
        names: names.iter().map(|name| name.parse().unwrap()).collect(),
        disk: "/images/disk.ext4".into(),
        size: ByteSize::from_gib(8),
        storage: ByteSize::from_bytes(storage),
        imported: "2026-12-27T08:09:10.123Z".to_owned(),
        configuration: ImageConfiguration::default(),
    }
}

#[test]
fn each_name_has_a_line_in_the_table() {
    let images = [
        image(&["alpine:3", "alpine"], "a", 9 << 20),
        image(&["localhost:5000/app:1"], "b", (300 << 20) + 1),
        image(&[], "c", 4096),
    ];
    let mut output = Vec::new();
    write_table(&mut output, &images).unwrap();
    let expected = "\
NAME                  DIGEST        SIZE    IMPORTED
alpine:3              ca978112ca1b  9MiB    2026-12-27T08:09:10Z
alpine:latest         ca978112ca1b  9MiB    2026-12-27T08:09:10Z
localhost:5000/app:1  3e23e8160039  301MiB  2026-12-27T08:09:10Z
-                     2e7d2c03a950  1MiB    2026-12-27T08:09:10Z
";
    assert_eq!(String::from_utf8(output).unwrap(), expected);
}

#[test]
fn the_document_has_complete_names() {
    let document = ListedImage::from(image(&["alpine"], "a", 4096));
    let expected = serde_json::json!({
        "names": ["docker.io/library/alpine:latest"],
        "digest": Digest::of(b"a").to_string(),
        "disk": "/images/disk.ext4",
        "size": "8GiB",
        "storage": "4KiB",
        "imported": "2026-12-27T08:09:10.123Z",
    });
    assert_eq!(serde_json::to_value(document).unwrap(), expected);
}
