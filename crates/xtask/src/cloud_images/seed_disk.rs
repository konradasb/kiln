//! The seed disk for `cloud-init`: an ISO 9660 file system with a few files in its root directory.
//!
//! `cloud-init` reads its configuration from a file system with the label `cidata`, which must be
//! ISO 9660 or FAT. The programs that create one differ between macOS and the Linux distributions,
//! and are often not installed. An ISO 9660 image without extensions needs only fixed headers, one
//! directory and the files, so this module writes it.
//!
//! The names of the files contain `-` and more than 8 characters. The strictest level of the
//! standard forbids both, but Linux accepts them, and converts the names to lower case.

use std::error::Error;

/// The size of a sector.
const SECTOR_SIZE: usize = 2048;

/// The label by which `cloud-init` finds the disk.
const LABEL: &str = "cidata";

/// The sector of the volume descriptor. The sectors before it are reserved for boot loaders.
const DESCRIPTOR_SECTOR: usize = 16;

/// The sector of the path table with little-endian numbers. Linux ignores the path tables, but the
/// standard requires them.
const LITTLE_ENDIAN_TABLE_SECTOR: u32 = 18;

/// The sector of the path table with big-endian numbers.
const BIG_ENDIAN_TABLE_SECTOR: u32 = 19;

/// The size of a path table that contains only the root directory.
const PATH_TABLE_SIZE: u32 = 10;

/// The sector of the root directory, which consists of a single sector.
const ROOT_SECTOR: u32 = 20;

/// The name of a directory in its own records and in the path tables.
const OWN_NAME: &[u8] = &[0];

/// The name of the parent directory. The root directory is its own parent.
const PARENT_NAME: &[u8] = &[1];

/// The flags in the record of a file.
const FILE: u8 = 0;

/// The flags in the record of a directory.
const DIRECTORY: u8 = 2;

/// The date of all files: 1 January 2026, 00:00 UTC.
const DATE: [u8; 7] = [126, 1, 1, 0, 0, 0, 0];

/// Returns the image of a disk with these files, which are pairs of a name and the content. The
/// names must be sorted.
pub(super) fn image(files: &[(&str, Vec<u8>)]) -> Result<Vec<u8>, Box<dyn Error>> {
    let sector_size = u32::try_from(SECTOR_SIZE)?;
    let mut directory = record(OWN_NAME, ROOT_SECTOR, sector_size, DIRECTORY)?;
    directory.extend(record(PARENT_NAME, ROOT_SECTOR, sector_size, DIRECTORY)?);
    let mut contents = Vec::new();
    let mut next_sector = ROOT_SECTOR + 1;
    for (name, content) in files {
        let size = u32::try_from(content.len())?;
        // `;1` is the version of the file.
        let name = format!("{};1", name.to_ascii_uppercase());
        directory.extend(record(name.as_bytes(), next_sector, size, FILE)?);
        contents.extend(content);
        pad(&mut contents);
        next_sector += size.div_ceil(sector_size);
    }
    if directory.len() > SECTOR_SIZE {
        return Err("the directory of the seed disk is larger than a sector".into());
    }
    let mut image = vec![0; DESCRIPTOR_SECTOR * SECTOR_SIZE];
    for sector in [
        volume_descriptor(next_sector)?,
        // The end of the volume descriptors.
        b"\xffCD001\x01".to_vec(),
        path_table(ROOT_SECTOR.to_le_bytes(), 1_u16.to_le_bytes()),
        path_table(ROOT_SECTOR.to_be_bytes(), 1_u16.to_be_bytes()),
        directory,
    ] {
        image.extend(sector);
        pad(&mut image);
    }
    image.extend(contents);
    Ok(image)
}

/// Returns the primary volume descriptor of a disk with this number of sectors.
fn volume_descriptor(sectors: u32) -> Result<Vec<u8>, Box<dyn Error>> {
    let mut descriptor = b"\x01CD001\x01\0".to_vec();
    descriptor.extend(text("", 32));
    descriptor.extend(text(LABEL, 32));
    descriptor.extend([0; 8]);
    descriptor.extend(both_orders(sectors));
    descriptor.extend([0; 32]);
    // The volume is the only one of its set.
    descriptor.extend(both_orders_short(1));
    descriptor.extend(both_orders_short(1));
    descriptor.extend(both_orders_short(u16::try_from(SECTOR_SIZE)?));
    descriptor.extend(both_orders(PATH_TABLE_SIZE));
    // A zero after each path table stands for the absent second copy.
    descriptor.extend(LITTLE_ENDIAN_TABLE_SECTOR.to_le_bytes());
    descriptor.extend([0; 4]);
    descriptor.extend(BIG_ENDIAN_TABLE_SECTOR.to_be_bytes());
    descriptor.extend([0; 4]);
    let size = u32::try_from(SECTOR_SIZE)?;
    descriptor.extend(record(OWN_NAME, ROOT_SECTOR, size, DIRECTORY)?);
    // The volume set, the publisher, the author and the application, and then the names of three
    // files with the copyright, an abstract and a bibliography.
    descriptor.extend(text("", 4 * 128 + 3 * 37));
    // The times of the creation, the modification, the expiration and the first use.
    for _ in 0..4 {
        descriptor.extend(b"0000000000000000\0");
    }
    // The version of the format.
    descriptor.push(1);
    Ok(descriptor)
}

/// Returns the path table with the root directory, whose parent has the number 1: itself.
fn path_table(root: [u8; 4], parent: [u8; 2]) -> Vec<u8> {
    let name_length = 1;
    let mut table = vec![name_length, 0];
    table.extend(root);
    table.extend(parent);
    table.extend(OWN_NAME);
    table.push(0);
    table
}

/// Returns the directory record of a file or a directory.
fn record(name: &[u8], sector: u32, size: u32, flags: u8) -> Result<Vec<u8>, Box<dyn Error>> {
    // The length of the record, which is added at the end, and that of the extended attributes.
    let mut record = vec![0, 0];
    record.extend(both_orders(sector));
    record.extend(both_orders(size));
    record.extend(DATE);
    // The two fields after the flags are for interleaved files.
    record.extend([flags, 0, 0]);
    record.extend(both_orders_short(1));
    record.push(u8::try_from(name.len())?);
    record.extend(name);
    // The length of a record is even.
    if !record.len().is_multiple_of(2) {
        record.push(0);
    }
    record[0] = u8::try_from(record.len())?;
    Ok(record)
}

/// Returns a number in little-endian and then in big-endian order.
fn both_orders(number: u32) -> Vec<u8> {
    [number.to_le_bytes(), number.to_be_bytes()].concat()
}

/// Returns a 16-bit number in little-endian and then in big-endian order.
fn both_orders_short(number: u16) -> Vec<u8> {
    [number.to_le_bytes(), number.to_be_bytes()].concat()
}

/// Returns a text with spaces up to a length.
fn text(text: &str, length: usize) -> Vec<u8> {
    format!("{text:length$}").into_bytes()
}

/// Adds zeros up to the end of the sector.
fn pad(data: &mut Vec<u8>) {
    data.resize(data.len().next_multiple_of(SECTOR_SIZE), 0);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the little-endian number at a position, and checks that a big-endian copy follows.
    fn number(data: &[u8], position: usize) -> usize {
        let bytes = |start: usize| data[start..start + 4].try_into().unwrap();
        let number = u32::from_le_bytes(bytes(position));
        assert_eq!(number, u32::from_be_bytes(bytes(position + 4)));
        usize::try_from(number).unwrap()
    }

    /// Returns the part of an image that a directory record describes.
    fn extent<'a>(image: &'a [u8], record: &[u8]) -> &'a [u8] {
        let start = number(record, 2) * SECTOR_SIZE;
        &image[start..start + number(record, 10)]
    }

    #[test]
    fn files_are_found_through_the_volume_descriptor() {
        let files = [
            ("empty", Vec::new()),
            ("kiln-agent", vec![7; SECTOR_SIZE + 1]),
            ("user-data", b"#!/bin/sh\n".to_vec()),
        ];
        let image = image(&files).unwrap();
        let descriptor = &image[DESCRIPTOR_SECTOR * SECTOR_SIZE..][..SECTOR_SIZE];
        assert!(descriptor.starts_with(b"\x01CD001\x01"));
        assert_eq!(&descriptor[40..72], format!("{LABEL:32}").as_bytes());
        assert_eq!(number(descriptor, 80) * SECTOR_SIZE, image.len());
        assert_eq!(descriptor[881], 1);

        let mut directory = extent(&image, &descriptor[156..190]);
        let mut found = Vec::new();
        // The rest of the sector contains zeros.
        while directory[0] != 0 {
            let (record, rest) = directory.split_at(usize::from(directory[0]));
            let name = &record[33..33 + usize::from(record[32])];
            found.push((name.to_vec(), extent(&image, record).to_vec()));
            directory = rest;
        }
        // The first two records are the directory itself and its parent.
        let names: Vec<_> = found.iter().map(|(name, _)| name.as_slice()).collect();
        let expected: [&[u8]; 5] = [&[0], &[1], b"EMPTY;1", b"KILN-AGENT;1", b"USER-DATA;1"];
        assert_eq!(names, expected);
        for ((_, found), (_, content)) in found[2..].iter().zip(&files) {
            assert_eq!(found, content);
        }
    }

    #[test]
    fn too_many_files_are_an_error() {
        let files = vec![("name", Vec::new()); 60];
        assert!(image(&files).is_err());
    }
}
