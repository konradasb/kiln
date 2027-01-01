//! A writer of tar archives, and of images in the format of `docker save`.

use crate::Digest;

/// The properties of a file in an archive.
#[derive(Clone, Debug)]
pub struct Header<'header> {
    /// The path.
    pub path: &'header [u8],
    /// The type, such as `b'0'` for a file.
    pub kind: u8,
    /// The target of a link.
    pub target: &'header [u8],
    /// The permissions.
    pub permissions: u16,
    /// The ID of the user.
    pub user: u32,
    /// The ID of the group.
    pub group: u32,
    /// The time of the last modification: seconds and nanoseconds since 1970.
    pub modified: (i64, u32),
    /// The major and the minor number of a device.
    pub device: (u32, u32),
    /// The extended attributes.
    pub attributes: &'header [(&'header str, &'header [u8])],
}

impl Default for Header<'_> {
    fn default() -> Self {
        Self {
            path: b"file",
            kind: b'0',
            target: b"",
            permissions: 0o644,
            user: 0,
            group: 0,
            modified: (0, 0),
            device: (0, 0),
            attributes: &[],
        }
    }
}

/// A writer of an archive in the pax format.
#[derive(Clone, Debug, Default)]
pub struct ArchiveWriter {
    /// The archive so far.
    archive: Vec<u8>,
}

impl ArchiveWriter {
    /// Adds a file with its content.
    pub fn add(&mut self, header: &Header<'_>, content: &[u8]) {
        self.add_with_records(header, &[], content.len() as u64, content);
    }

    /// Adds a sparse file with this size. The segments consist of an offset and the content.
    pub fn add_sparse(&mut self, header: &Header<'_>, size: u64, segments: &[(u64, &[u8])]) {
        let mut map = format!("{}\n", segments.len());
        for (offset, content) in segments {
            map.extend([format!("{offset}\n{}\n", content.len())]);
        }
        let mut content = map.into_bytes();
        content.resize(content.len().next_multiple_of(512), 0);
        for (_, segment) in segments {
            content.extend_from_slice(segment);
        }
        let size = size.to_string();
        let records: [(&str, &[u8]); 4] = [
            ("GNU.sparse.major", b"1"),
            ("GNU.sparse.minor", b"0"),
            ("GNU.sparse.name", header.path),
            ("GNU.sparse.realsize", size.as_bytes()),
        ];
        self.add_with_records(header, &records, content.len() as u64, &content);
    }

    /// Adds a file with additional pax records.
    fn add_with_records(
        &mut self,
        header: &Header<'_>,
        records: &[(&str, &[u8])],
        size: u64,
        content: &[u8],
    ) {
        let mut pax = Vec::new();
        for (key, value) in records {
            add_record(&mut pax, key, value);
        }
        if header.path.len() > 100 {
            add_record(&mut pax, "path", header.path);
        }
        if header.target.len() > 100 {
            add_record(&mut pax, "linkpath", header.target);
        }
        for (key, id) in [("uid", header.user), ("gid", header.group)] {
            if id > 0o777_7777 {
                add_record(&mut pax, key, id.to_string().as_bytes());
            }
        }
        if header.modified.1 != 0 || header.modified.0 < 0 {
            add_record(&mut pax, "mtime", time(header.modified).as_bytes());
        }
        for (name, value) in header.attributes {
            add_record(&mut pax, &format!("SCHILY.xattr.{name}"), value);
        }
        if !pax.is_empty() {
            let pax_header = Header {
                path: b"pax",
                kind: b'x',
                ..Header::default()
            };
            self.add_block(&pax_header, pax.len() as u64);
            self.add_content(&pax);
        }
        self.add_block(header, size);
        self.add_content(content);
    }

    /// Adds the block with the fixed fields.
    fn add_block(&mut self, header: &Header<'_>, size: u64) {
        let mut block = [0; 512];
        let mut put = |position: usize, bytes: &[u8], length: usize| {
            let length = bytes.len().min(length);
            block[position..position + length].copy_from_slice(&bytes[..length]);
        };
        let octal = |number: u64, digits: usize| format!("{number:0digits$o}").into_bytes();
        put(0, header.path, 100);
        put(100, &octal(header.permissions.into(), 7), 7);
        put(108, &octal(u64::from(header.user) & 0o777_7777, 7), 7);
        put(116, &octal(u64::from(header.group) & 0o777_7777, 7), 7);
        put(124, &octal(size, 11), 11);
        put(
            136,
            &octal(header.modified.0.max(0).cast_unsigned(), 11),
            11,
        );
        put(156, &[header.kind], 1);
        put(157, header.target, 100);
        put(257, b"ustar\x0000", 8);
        put(329, &octal(header.device.0.into(), 7), 7);
        put(337, &octal(header.device.1.into(), 7), 7);
        correct_checksum(&mut block);
        self.archive.extend(block);
    }

    /// Adds content and its padding.
    fn add_content(&mut self, content: &[u8]) {
        self.archive.extend_from_slice(content);
        let end = self.archive.len().next_multiple_of(512);
        self.archive.resize(end, 0);
    }

    /// Returns the complete archive.
    #[must_use]
    pub fn finish(mut self) -> Vec<u8> {
        self.archive.extend([0; 1024]);
        self.archive
    }
}

/// Writes the checksum of a header in an archive to its field.
pub fn correct_checksum(header: &mut [u8; 512]) {
    // The sum includes its own field as spaces.
    header[148..156].fill(b' ');
    let checksum: u64 = header.iter().map(|byte| u64::from(*byte)).sum();
    header[148..155].copy_from_slice(format!("{checksum:06o}\0").as_bytes());
}

/// Adds a record, whose length includes its own digits.
fn add_record(records: &mut Vec<u8>, key: &str, value: &[u8]) {
    let rest = key.len() + value.len() + 3;
    let mut length = rest + 1;
    while length != rest + length.to_string().len() {
        length = rest + length.to_string().len();
    }
    records.extend(format!("{length} {key}=").bytes());
    records.extend_from_slice(value);
    records.push(b'\n');
}

/// Returns a time as a decimal number.
fn time((seconds, nanoseconds): (i64, u32)) -> String {
    if seconds < 0 && nanoseconds > 0 {
        let fraction = 1_000_000_000 - nanoseconds;
        return format!("-{}.{fraction:09}", -(seconds + 1));
    }
    format!("{seconds}.{nanoseconds:09}")
}

/// Returns an archive in the format of `docker save`. `layers` are archives, which can be
/// compressed. `digests` identify the archives without compression.
#[must_use]
pub fn docker_archive(name: &str, layers: &[Vec<u8>], digests: &[Digest]) -> Vec<u8> {
    docker_archive_with(name, layers, digests, r#"{"Cmd":["true"]}"#)
}

/// Returns the same archive with the JSON object `settings` as the configuration of the program.
#[must_use]
pub fn docker_archive_with(
    name: &str,
    layers: &[Vec<u8>],
    digests: &[Digest],
    settings: &str,
) -> Vec<u8> {
    let architecture = crate::Architecture::HOST;
    let digests: Vec<_> = digests
        .iter()
        .map(|digest| format!("\"{digest}\""))
        .collect();
    let configuration = format!(
        r#"{{"architecture":"{architecture}","os":"linux","config":{settings},
            "rootfs":{{"type":"layers","diff_ids":[{}]}}}}"#,
        digests.join(",")
    );
    let paths: Vec<_> = (0..layers.len())
        .map(|number| format!("{number}/layer.tar"))
        .collect();
    let quoted: Vec<_> = paths.iter().map(|path| format!("\"{path}\"")).collect();
    let manifest = format!(
        r#"[{{"Config":"config.json","RepoTags":["{name}"],"Layers":[{}]}}]"#,
        quoted.join(",")
    );
    let mut writer = ArchiveWriter::default();
    let mut add = |path: &str, content: &[u8]| {
        let header = Header {
            path: path.as_bytes(),
            ..Header::default()
        };
        writer.add(&header, content);
    };
    for (path, layer) in paths.iter().zip(layers) {
        add(path, layer);
    }
    add("config.json", configuration.as_bytes());
    add("manifest.json", manifest.as_bytes());
    writer.finish()
}
