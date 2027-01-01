//! The selection of an image, and the formats that contain one.

use std::cell::Cell;
use std::fs::{self, File};
use std::io::{self, Cursor};
use std::slice;

use kiln_test_files::TestDirectory;

use super::*;
use crate::limits::{MAX_ARCHIVE_IMAGES, MAX_ARCHIVE_PATHS, MAX_PATH_LENGTH};
use crate::verification::{MemoryDisk, check_disk, docker_archive};
use crate::{
    Architecture, BlobSource, Digest, DiskSettings, Image, ImageArchive, LayoutDirectory,
    Selection, decompress, write_disk,
};

/// The architecture that the host does not have.
const OTHER: Architecture = match Architecture::HOST {
    Architecture::Amd64 => Architecture::Arm64,
    Architecture::Arm64 => Architecture::Amd64,
};

/// The media type of a manifest.
const MANIFEST: &str = "application/vnd.oci.image.manifest.v1+json";

/// The media type of an index.
const INDEX: &str = "application/vnd.oci.image.index.v1+json";

/// A directory that is removed at the end of the test.
pub(super) struct Directory(TestDirectory);

impl Directory {
    /// Creates an empty directory.
    pub(super) fn new() -> Self {
        Self(TestDirectory::new("oci-image"))
    }

    /// Writes an archive, and opens it.
    pub(super) fn archive(&self, content: &[u8]) -> Result<ImageArchive, ImageError> {
        let path = self.0.join("archive.tar");
        fs::write(&path, content).unwrap();
        ImageArchive::read(File::open(path).unwrap())
    }
}

/// Returns an image with one file.
fn image(content: &str) -> MemoryImage {
    MemoryImage::new(&[layer(&[file("file", content)])])
}

/// Returns the description of a part in an index. `properties` are further JSON properties.
fn descriptor(media_type: &str, digest: Digest, properties: &str) -> String {
    format!(r#"{{"mediaType":"{media_type}","digest":"{digest}","size":1{properties}}}"#)
}

/// Returns a property with the platform of a manifest.
fn platform(architecture: Architecture, variant: &str) -> String {
    format!(r#","platform":{{"architecture":"{architecture}","os":"linux","variant":"{variant}"}}"#)
}

/// Returns a property with the name of a manifest.
fn name(name: &str) -> String {
    format!(r#","annotations":{{"io.containerd.image.name":"{name}"}}"#)
}

/// Returns an index.
fn index(manifests: &[String]) -> Vec<u8> {
    format!(
        r#"{{"schemaVersion":2,"manifests":[{}]}}"#,
        manifests.join(",")
    )
    .into_bytes()
}

/// Returns a selection by name.
fn named(name: &str) -> Selection {
    Selection {
        name: Some(name.to_owned()),
        ..Selection::default()
    }
}

/// Converts an image, and returns the content of `file`.
fn file_content(image: &Image, source: &impl BlobSource) -> Result<String, ImageError> {
    let disk = MemoryDisk::default();
    let settings = DiskSettings {
        free_space: ByteSize::from_mib(300),
        max_size: MAX_SIZE,
    };
    write_disk(image, image.open_layers(source)?, &disk, settings)?;
    let contents = check_disk(&disk);
    Ok(String::from_utf8(content(&contents.files[&b"file"[..]])).unwrap())
}

#[test]
fn the_index_selects_the_platform() {
    let mut store = image("host");
    let host = store.manifest.clone();
    let host = store.add(&host);
    let newer = store.add(b"not a manifest");
    let nested = store.add(&index(&[
        descriptor(MANIFEST, newer, &platform(OTHER, "")),
        descriptor(MANIFEST, newer, &platform(Architecture::HOST, "v9")),
        descriptor(MANIFEST, host, &platform(Architecture::HOST, "")),
    ]));
    let index = index(&[descriptor(INDEX, nested, "")]);
    let found = Image::from_index(&index, &store, &Selection::default()).unwrap();
    assert_eq!(*found.digest(), host);
    assert_eq!(file_content(&found, &store).unwrap(), "host");
}

#[test]
fn an_image_for_another_platform_is_refused() {
    let mut store = image("host");
    let manifest = store.manifest.clone();
    let digest = store.add(&manifest);
    let other = index(&[descriptor(MANIFEST, digest, &platform(OTHER, ""))]);
    let error = Image::from_index(&other, &store, &Selection::default()).unwrap_err();
    let ImageError::Platform { available, .. } = error else {
        panic!("{error}");
    };
    assert_eq!(available, [format!("linux/{OTHER}/")]);
    // The index does not contain the platform, but the configuration does.
    let unknown = index(&[descriptor(MANIFEST, digest, "")]);
    let selection = Selection {
        architecture: OTHER,
        ..Selection::default()
    };
    let error = Image::from_index(&unknown, &store, &selection).unwrap_err();
    assert!(matches!(error, ImageError::Platform { .. }), "{error}");
}

#[test]
fn the_name_selects_an_image() {
    let mut store = image("first");
    let manifest = store.manifest.clone();
    let first = store.add(&manifest);
    let other = image("second");
    store.blobs.extend(other.blobs);
    let second = store.add(&other.manifest);
    let both = index(&[
        descriptor(MANIFEST, first, &name("docker.io/library/first:1")),
        descriptor(MANIFEST, second, &name("docker.io/library/second:2")),
    ]);
    let find = |selection| Image::from_index(&both, &store, &selection);
    assert_eq!(
        *find(named("docker.io/library/second:2")).unwrap().digest(),
        second
    );
    let error = find(Selection::default()).unwrap_err();
    assert!(matches!(error, ImageError::SeveralImages(names) if names.len() == 2));
    let error = find(named("third")).unwrap_err().to_string();
    assert!(
        error.contains("available: docker.io/library/first:1, "),
        "{error}"
    );
    // An image can have several names.
    let same = index(&[
        descriptor(MANIFEST, first, &name("a")),
        descriptor(MANIFEST, first, &name("b")),
    ]);
    let found = Image::from_index(&same, &store, &Selection::default()).unwrap();
    assert_eq!(*found.digest(), first);
}

/// `skopeo copy` with the tag of an earlier image keeps the earlier one, without its name.
#[test]
fn a_replaced_image_in_a_layout_is_another_image() {
    let mut store = image("old");
    let manifest = store.manifest.clone();
    let old = store.add(&manifest);
    let other = image("new");
    store.blobs.extend(other.blobs);
    let new = store.add(&other.manifest);
    let find = |manifests: &[String], selection| {
        let found = Image::from_index(&index(manifests), &store, &selection)?;
        let names = found.names().iter().map(ToString::to_string);
        Ok((*found.digest(), names.collect::<Vec<_>>()))
    };
    let both = [
        descriptor(MANIFEST, old, ""),
        descriptor(MANIFEST, new, &name("app:1")),
    ];
    let error: ImageError = find(&both, Selection::default()).unwrap_err();
    let ImageError::SeveralImages(available) = error else {
        panic!("{error}");
    };
    assert_eq!(available, ["app:1".to_owned(), old.to_string()]);
    let app = vec!["docker.io/library/app:1".to_owned()];
    assert_eq!(find(&both, named("app:1")).unwrap(), (new, app.clone()));
    // An image without a name can be selected too.
    assert_eq!(find(&both, named(&available[1])).unwrap(), (old, vec![]));

    // These are the platforms of one image.
    let platforms = [
        descriptor(MANIFEST, old, &platform(OTHER, "")),
        descriptor(MANIFEST, new, &platform(Architecture::HOST, "")),
    ];
    assert_eq!(find(&platforms, Selection::default()).unwrap().0, new);
}

/// `oras cp --to-oci-layout` lists the index with the tag, and then each of its manifests.
#[test]
fn a_layout_can_list_an_index_and_its_manifests() {
    let mut store = image("app");
    let manifest = store.manifest.clone();
    let app = store.add(&manifest);
    let other = store.add(b"{}");
    let platforms = [
        descriptor(MANIFEST, other, &platform(OTHER, "")),
        descriptor(MANIFEST, app, &platform(Architecture::HOST, "")),
    ];
    let whole = store.add(&index(&platforms));
    let tag = r#","annotations":{"org.opencontainers.image.ref.name":"3"}"#;
    let [first, second] = platforms;
    let mut manifests = vec![descriptor(INDEX, whole, tag), first, second];
    let find =
        |manifests: &[String]| Image::from_index(&index(manifests), &store, &Selection::default());
    assert_eq!(*find(&manifests).unwrap().digest(), app);
    // A further image is not a part of this one.
    manifests.push(descriptor(MANIFEST, Digest::of(b"another image"), ""));
    let error = find(&manifests).unwrap_err();
    assert!(matches!(error, ImageError::SeveralImages(_)), "{error}");
}

/// A source that counts how often a part is opened.
struct CountedParts<'store> {
    /// The parts.
    store: &'store MemoryImage,
    /// The number of opened parts.
    opened: Cell<usize>,
}

impl BlobSource for CountedParts<'_> {
    type Reader = <MemoryImage as BlobSource>::Reader;

    fn open(&self, digest: &Digest) -> io::Result<Self::Reader> {
        self.opened.set(self.opened.get() + 1);
        self.store.open(digest)
    }
}

#[test]
fn an_index_that_is_listed_many_times_is_read_once() {
    let mut store = image("first");
    let first = store.manifest.clone();
    let first = store.add(&first);
    let second = store.add(b"another manifest");
    let nested = store.add(&index(&[]));
    let mut manifests = vec![descriptor(INDEX, nested, ""); 1000];
    manifests.extend([first, second].map(|digest| descriptor(MANIFEST, digest, "")));
    let source = CountedParts {
        store: &store,
        opened: Cell::new(0),
    };
    let error = Image::from_index(&index(&manifests), &source, &Selection::default()).unwrap_err();
    assert!(matches!(error, ImageError::SeveralImages(_)), "{error}");
    assert_eq!(source.opened.get(), 1);
}

/// `cosign save` adds signatures and attestations, and `oras cp --recursive` other documents.
#[test]
fn documents_about_an_image_are_not_images() {
    let mut store = image("app");
    let manifest = store.manifest.clone();
    let app = store.add(&manifest);
    let kind = |kind| format!(r#","annotations":{{"kind":"dev.cosignproject.cosign/{kind}"}}"#);
    let artifact = |media_type| format!(r#","artifactType":"{media_type}""#);
    let document = |properties: &str| descriptor(MANIFEST, Digest::of(b"document"), properties);
    for (image, document) in [
        (kind("image"), document(&kind("sigs"))),
        (kind("image"), document(&kind("atts"))),
        (String::new(), document(&artifact("application/spdx+json"))),
        (
            artifact("application/vnd.oci.image.config.v1+json"),
            document(&artifact("application/spdx+json")),
        ),
    ] {
        let layout = index(&[document, descriptor(MANIFEST, app, &image)]);
        let found = Image::from_index(&layout, &store, &Selection::default()).unwrap();
        assert_eq!(*found.digest(), app);
    }
}

#[test]
fn a_tag_of_several_images_selects_none() {
    let mut store = image("old");
    let manifest = store.manifest.clone();
    let old = store.add(&manifest);
    let other = image("new");
    store.blobs.extend(other.blobs);
    let new = store.add(&other.manifest);
    let tagged = |name: &str| {
        format!(
            r#","annotations":{{"io.containerd.image.name":"{name}","org.opencontainers.image.ref.name":"1"}}"#
        )
    };
    let start = index(&[
        descriptor(MANIFEST, old, &tagged("old:1")),
        descriptor(MANIFEST, new, &tagged("new:1")),
    ]);
    let error = Image::from_index(&start, &store, &named("1")).unwrap_err();
    assert!(
        matches!(&error, ImageError::SeveralImages(names) if *names == ["new:1", "old:1"]),
        "{error}"
    );
}

#[test]
fn an_index_that_contains_itself_is_refused() {
    let mut store = MemoryImage::default();
    let mut digest = Digest::of(b"");
    for _ in 0..10 {
        digest = store.add(&index(&[descriptor(INDEX, digest, "")]));
    }
    let start = index(&[descriptor(INDEX, digest, "")]);
    let error = Image::from_index(&start, &store, &Selection::default()).unwrap_err();
    assert!(matches!(error, ImageError::IndexDepth), "{error}");
}

#[test]
fn damaged_parts_are_refused() {
    let store = image("content");
    for digest in store.blobs.keys() {
        let mut damaged = store.clone();
        damaged.blobs.get_mut(digest).unwrap()[5] ^= 1;
        let error = damaged.convert(MAX_SIZE).unwrap_err();
        let ImageError::WrongDigest { expected, .. } = &error else {
            panic!("{error}");
        };
        assert_eq!(expected, digest);
        damaged.blobs.remove(digest);
        let error = damaged.convert(MAX_SIZE).unwrap_err();
        assert!(matches!(error, ImageError::Missing(_)), "{error}");
    }
}

#[test]
fn documents_have_a_maximum_size() {
    let mut store = image("content");
    let large = store.add(&vec![b' '; (4 << 20) + 1]);
    let start = index(&[descriptor(MANIFEST, large, "")]);
    let error = Image::from_index(&start, &store, &Selection::default()).unwrap_err();
    assert!(
        matches!(error, ImageError::DocumentSize("manifest")),
        "{error}"
    );
}

#[test]
fn the_configuration_is_read() {
    let mut store = MemoryImage::default();
    let configuration = store.add(
        br#"{"architecture":"","os":"","rootfs":{"type":"layers","diff_ids":[]},"config":{
            "User":"postgres","ExposedPorts":{"80/tcp":{},"53/udp":{}},"Env":["A=b","C="],
            "Entrypoint":["/start","--now"],"Cmd":null,"Volumes":{"/data":{}},
            "WorkingDir":"/home","Labels":{"key":"value"},"StopSignal":"SIGQUIT","New":[1]}}"#,
    );
    let media_type = "application/vnd.oci.image.config.v1+json";
    let manifest = format!(
        r#"{{"config":{},"layers":[]}}"#,
        descriptor(media_type, configuration, "")
    );
    let image = Image::from_manifest(manifest.as_bytes(), &store, Architecture::HOST).unwrap();
    let settings = image.configuration();
    assert_eq!(settings.entrypoint, ["/start", "--now"]);
    assert_eq!(settings.command, [""; 0]);
    assert_eq!(settings.environment, ["A=b", "C="]);
    assert_eq!(settings.user, "postgres");
    assert_eq!(settings.working_directory, "/home");
    assert_eq!(settings.stop_signal.as_deref(), Some("SIGQUIT"));
    assert_eq!(settings.exposed_ports, ["53/udp", "80/tcp"]);
    assert_eq!(settings.volumes, ["/data"]);
    assert_eq!(
        settings.labels,
        [("key".to_owned(), "value".to_owned())].into()
    );
}

#[test]
fn a_layout_can_be_a_directory_or_an_archive() {
    let mut store = image("content");
    let manifest = store.manifest.clone();
    let digest = store.add(&manifest);
    let index = index(&[descriptor(MANIFEST, digest, "")]);

    let directory = Directory::new();
    let missing = LayoutDirectory::new(&directory.0);
    let error = missing.image(&Selection::default()).unwrap_err();
    assert!(matches!(error, ImageError::NoImage), "{error}");
    fs::create_dir(directory.0.join("index.json")).unwrap();
    let error = missing.image(&Selection::default()).unwrap_err();
    assert!(error.to_string().contains("this is not a file"), "{error}");
    fs::remove_dir(directory.0.join("index.json")).unwrap();

    fs::create_dir_all(directory.0.join("blobs/sha256")).unwrap();
    fs::write(directory.0.join("index.json"), &index).unwrap();
    let mut writer = ArchiveWriter::default();
    for (digest, content) in &store.blobs {
        let path = format!("blobs/sha256/{}", digest.digits());
        fs::write(directory.0.join(&path), content).unwrap();
        writer.add(&file(&path, "").0, content);
    }
    writer.add(&file("./index.json", "").0, &index);

    let layout = LayoutDirectory::new(&directory.0);
    let image = layout.image(&Selection::default()).unwrap();
    assert_eq!(file_content(&image, &layout).unwrap(), "content");
    let archive = directory.archive(&writer.finish()).unwrap();
    let image = archive.image(&Selection::default()).unwrap();
    assert_eq!(*image.digest(), digest);
    assert_eq!(file_content(&image, &archive).unwrap(), "content");
}

#[test]
fn an_archive_of_docker_is_read() {
    let layers = [layer(&[file("file", "old")]), layer(&[file("file", "new")])];
    let digests = layers.each_ref().map(|layer| Digest::of(layer));
    let directory = Directory::new();
    let archive = directory
        .archive(&docker_archive("name:1", &layers, &digests))
        .unwrap();
    for selection in [Selection::default(), named("name:1")] {
        let image = archive.image(&selection).unwrap();
        assert_eq!(image.configuration().command, ["true"]);
        assert_eq!(file_content(&image, &archive).unwrap(), "new");
    }
    let error = archive.image(&named("name:2")).unwrap_err();
    assert!(matches!(error, ImageError::NoSuchImage { .. }), "{error}");

    // The digests are those of the archives without compression.
    let compressed = layers.each_ref().map(|layer| {
        ruzstd::encoding::compress_to_vec(
            Cursor::new(layer),
            ruzstd::encoding::CompressionLevel::Fastest,
        )
    });
    let archive = directory
        .archive(&docker_archive("name", &compressed, &digests))
        .unwrap();
    let image = archive.image(&Selection::default()).unwrap();
    assert_eq!(file_content(&image, &archive).unwrap(), "new");

    let wrong = [digests[1], digests[0]];
    let archive = directory
        .archive(&docker_archive("name", &layers, &wrong))
        .unwrap();
    let image = archive.image(&Selection::default()).unwrap();
    let error = file_content(&image, &archive).unwrap_err();
    assert!(matches!(error, ImageError::WrongDigest { .. }), "{error}");
}

/// Returns an archive of `docker save` with this manifest, and with other files.
fn archive_with_manifest(manifest: &str, files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut writer = ArchiveWriter::default();
    for (path, content) in files {
        writer.add(&file(path, "").0, content);
    }
    writer.add(&file("manifest.json", "").0, manifest.as_bytes());
    writer.finish()
}

#[test]
fn only_the_configuration_of_the_selected_image_is_read() {
    let directory = Directory::new();
    let manifest = r#"[{"Config":"missing","RepoTags":["first:1"],"Layers":[]},
        {"Config":"invalid","RepoTags":["second:2"],"Layers":[]},
        {"Config":"valid","RepoTags":["third:3"],"Layers":["layer"]}]"#;
    let layer = layer(&[file("file", "content")]);
    let configuration = format!(r#"{{"rootfs":{{"diff_ids":["{}"]}}}}"#, Digest::of(&layer));
    let files: [(&str, &[u8]); 3] = [
        ("invalid", b"{"),
        ("valid", configuration.as_bytes()),
        ("layer", &layer),
    ];
    let archive = archive_with_manifest(manifest, &files);
    let archive = directory.archive(&archive).unwrap();
    let image = archive.image(&named("third:3")).unwrap();
    assert_eq!(file_content(&image, &archive).unwrap(), "content");
    let error = archive.image(&named("first:1")).unwrap_err();
    assert!(matches!(error, ImageError::Missing(_)), "{error}");
    let error = archive.image(&named("second:2")).unwrap_err();
    assert!(matches!(error, ImageError::Document { .. }), "{error}");
    let error = archive.image(&Selection::default()).unwrap_err();
    let ImageError::SeveralImages(names) = error else {
        panic!("{error}");
    };
    assert_eq!(names, ["first:1", "second:2", "third:3"]);
}

#[test]
fn an_archive_has_a_maximum_number_of_images() {
    let directory = Directory::new();
    for (count, is_accepted) in [(MAX_ARCHIVE_IMAGES, true), (MAX_ARCHIVE_IMAGES + 1, false)] {
        let images = vec![r#"{"Config":"a","Layers":[]}"#; count];
        let manifest = format!("[{}]", images.join(","));
        let result = directory.archive(&archive_with_manifest(&manifest, &[]));
        assert_eq!(result.is_ok(), is_accepted);
        if let Err(error) = result {
            assert!(matches!(error, ImageError::ArchiveImages), "{error}");
        }
    }
}

#[test]
fn the_paths_in_an_archive_have_a_maximum_total_length() {
    let directory = Directory::new();
    let target = "a".repeat(MAX_PATH_LENGTH);
    for kind in *b"12" {
        let mut writer = ArchiveWriter::default();
        for number in 0..=MAX_ARCHIVE_PATHS.as_usize() / target.len() {
            writer.add(&special(&number.to_string(), kind, &target).0, b"");
        }
        let error = directory.archive(&writer.finish()).unwrap_err();
        assert!(matches!(error, ImageError::ArchivePaths), "{error}");
    }
}

#[test]
fn a_long_path_in_an_archive_is_ignored() {
    let directory = Directory::new();
    let layers = [layer(&[file("file", "content")])];
    let archive = docker_archive("name", &layers, &[Digest::of(&layers[0])]);
    let mut writer = ArchiveWriter::default();
    writer.add(&file(&"a/".repeat(100_000), "").0, b"");
    writer.add(&special("link", b'2', &"b/".repeat(100_000)).0, b"");
    // Without the zeros at the end, the second archive continues the first one.
    let mut both = writer.finish();
    both.truncate(both.len() - 1024);
    both.extend(archive);
    let archive = directory.archive(&both).unwrap();
    let image = archive.image(&Selection::default()).unwrap();
    assert_eq!(file_content(&image, &archive).unwrap(), "content");
}

/// Otherwise, the holes would have the content of the next files in the archive.
#[test]
fn a_sparse_file_in_an_archive_is_ignored() {
    let directory = Directory::new();
    let manifest = r#"[{"Config":"configuration","Layers":[]}]"#;
    let configuration: &[u8] = br#"{"rootfs":{"diff_ids":[]}}"#;
    let size = u64::try_from(configuration.len()).unwrap();
    for (size, is_found) in [(size, true), (size + 1, false)] {
        let mut writer = ArchiveWriter::default();
        let (header, _) = file("configuration", "");
        writer.add_sparse(&header, size, &[(0, configuration)]);
        writer.add(&file("manifest.json", "").0, manifest.as_bytes());
        let archive = directory.archive(&writer.finish()).unwrap();
        let result = archive.image(&Selection::default());
        assert_eq!(result.is_ok(), is_found);
        if let Err(error) = result {
            assert!(matches!(error, ImageError::Missing(_)), "{error}");
        }
    }
}

#[test]
fn other_files_are_not_archives_of_images() {
    let directory = Directory::new();
    let error = directory.archive(&layer(&[file("a", "")])).unwrap_err();
    assert!(matches!(error, ImageError::NoImage), "{error}");
    let error = directory.archive(&[b'x'; 2000]).unwrap_err();
    assert!(matches!(error, ImageError::Archive(_)), "{error}");
    let error = directory.archive(b"\x1f\x8b\x08\0\0\0\0\0").unwrap_err();
    assert!(matches!(error, ImageError::CompressedArchive), "{error}");
    let mut truncated = docker_archive("name", &[layer(&[])], &[Digest::of(b"")]);
    truncated.truncate(1000);
    assert!(directory.archive(&truncated).is_err());
}

#[test]
fn an_image_has_its_complete_names() {
    let mut store = image("content");
    let manifest = store.manifest.clone();
    let digest = store.add(&manifest);
    let named_descriptor = |annotations: &str| {
        let annotations = format!(r#","annotations":{{{annotations}}}"#);
        descriptor(MANIFEST, digest, &annotations)
    };
    let full = r#""io.containerd.image.name":"docker.io/library/app:1","org.opencontainers.image.ref.name":"1""#;
    let layout = r#""org.opencontainers.image.ref.name":"app:2""#;
    let start = index(&[named_descriptor(full), named_descriptor(layout)]);
    let names = |selection| {
        let image = Image::from_index(&start, &store, &selection).unwrap();
        let names = image.names().iter().map(ToString::to_string);
        names.collect::<Vec<_>>()
    };
    let (one, two) = ("docker.io/library/app:1", "docker.io/library/app:2");
    assert_eq!(names(Selection::default()), [one, two]);
    assert_eq!(names(named("app:1")), [one]);
    assert_eq!(names(named("docker.io/library/app:2")), [two]);

    // This name is only a tag.
    let tag = r#""org.opencontainers.image.ref.name":"latest""#;
    let start = index(&[named_descriptor(tag)]);
    let image = Image::from_index(&start, &store, &named("latest")).unwrap();
    assert_eq!(image.names(), []);
}

/// A name with a digest promises this content.
#[test]
fn an_image_has_no_name_with_another_digest() {
    let mut store = image("content");
    let manifest = store.manifest.clone();
    let digest = store.add(&manifest);
    let nested = store.add(&index(&[descriptor(MANIFEST, digest, "")]));
    let other = Digest::of(b"another image");
    let names_with = |digest: Digest| {
        let start = index(&[descriptor(INDEX, nested, &name(&format!("app@{digest}")))]);
        let image = Image::from_index(&start, &store, &Selection::default()).unwrap();
        image.names().len()
    };
    assert_eq!([nested, digest, other].map(names_with), [1, 1, 0]);

    let directory = Directory::new();
    let layer = layer(&[file("file", "content")]);
    let archive = docker_archive(
        &format!("app@{other}"),
        slice::from_ref(&layer),
        &[Digest::of(&layer)],
    );
    let archive = directory.archive(&archive).unwrap();
    let image = archive.image(&Selection::default()).unwrap();
    assert_eq!(image.names(), []);
}

#[test]
fn a_compressed_archive_is_decompressed() {
    let content = vec![7; 1 << 20];
    let compressed = ruzstd::encoding::compress_to_vec(
        Cursor::new(&content),
        ruzstd::encoding::CompressionLevel::Fastest,
    );
    for source in [&content, &compressed] {
        let mut output = Vec::new();
        decompress(&source[..], &mut output, ByteSize::from_mib(1)).unwrap();
        assert!(output == content);
        let limit = ByteSize::from_kib(1);
        decompress(&source[..], &mut output, limit).unwrap_err();
    }
    let mut full = &mut [0_u8; 10][..];
    let error = decompress(&content[..], &mut full, ByteSize::from_mib(1)).unwrap_err();
    assert!(error.is_storage_failure(), "{error}");
}
