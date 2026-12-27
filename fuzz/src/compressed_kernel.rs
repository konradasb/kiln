//! Files with a compressed kernel.

use std::fs::{self, File};
use std::io::{self, Read};

use arbitrary::Arbitrary;
use kiln_compressed_kernel::{CompressedKernel, Destination, HEADER_SIZE, Kernel, files, find};
use kiln_units::ByteSize;
use ruzstd::decoding::StreamingDecoder;
use ruzstd::encoding::{CompressionLevel, compress_to_vec};

use crate::directory::Directory;

/// A file, and the maximum size of the kernel.
#[derive(Arbitrary, Debug)]
struct Input<'data> {
    /// The compressed data.
    data: Data<'data>,
    /// The EFI program around the data.
    program: Program,
    /// Whether another EFI program contains the file.
    is_nested: bool,
    /// The maximum size of the kernel, up to 16 MiB.
    limit: u32,
}

/// Compressed data. The fuzzer does not have to discover the headers.
#[derive(Arbitrary, Debug)]
enum Data<'data> {
    /// Arbitrary bytes.
    Any(&'data [u8]),
    /// A gzip file with an arbitrary stream.
    Deflate(&'data [u8]),
    /// A Zstandard frame with arbitrary compressed blocks.
    Blocks(Vec<&'data [u8]>),
    /// A valid Zstandard frame, whose content consists of repeated parts.
    Frame(Vec<(&'data [u8], u8)>),
}

/// An EFI program that decompresses the kernel.
#[derive(Arbitrary, Clone, Copy, Debug)]
enum Program {
    /// There is no program.
    None,
    /// A program for gzip.
    Gzip,
    /// A program for Zstandard.
    Zstandard,
    /// A program for a format that Kiln does not support.
    Other,
}

/// The memory for a decoded kernel.
#[derive(Default)]
struct Memory(Vec<u8>);

impl Destination for Memory {
    fn write(&mut self, offset: ByteSize, bytes: &[u8]) -> io::Result<()> {
        assert_eq!(
            offset.as_usize(),
            self.0.len(),
            "the parts must be in order"
        );
        self.0.extend(bytes);
        Ok(())
    }

    fn read(&self, offset: ByteSize, bytes: &mut [u8]) -> io::Result<()> {
        // The decoder must read only what it has written.
        let start = offset.as_usize();
        bytes.copy_from_slice(&self.0[start..start + bytes.len()]);
        Ok(())
    }
}

impl Data<'_> {
    /// Returns the bytes in the file.
    fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Any(bytes) => bytes.to_vec(),
            Self::Deflate(stream) => [&files::gzip(&[])[..10], stream].concat(),
            Self::Blocks(blocks) => {
                let mut frame = files::zstandard(&[]);
                let last_block = frame.split_off(frame.len() - 3);
                for block in blocks {
                    // The type 2 is a compressed block.
                    let header = u32::try_from(block.len()).unwrap() << 3 | 2 << 1;
                    frame.extend(&header.to_le_bytes()[..3]);
                    frame.extend(*block);
                }
                frame.extend(last_block);
                frame
            }
            Self::Frame(_) => compress_to_vec(&self.content()[..], CompressionLevel::Fastest),
        }
    }

    /// Returns the content of a valid frame.
    fn content(&self) -> Vec<u8> {
        let Self::Frame(parts) = self else {
            return Vec::new();
        };
        let parts = parts.iter();
        let parts = parts.map(|(bytes, count)| bytes.repeat(usize::from(*count)));
        parts.collect::<Vec<_>>().concat()
    }
}

/// Finds and decodes the kernel in an arbitrary file.
pub fn compressed_kernel(data: &[u8]) {
    let Some(input) = crate::input::<Input<'_>>(data) else {
        return;
    };
    let data = input.data.bytes();
    let mut content = match input.program {
        Program::None => data.clone(),
        Program::Gzip => files::zboot("gzip", &data),
        Program::Zstandard => files::zboot("zstd", &data),
        Program::Other => files::zboot("lzma", &data),
    };
    if input.is_nested {
        content = files::unified_kernel_image(&content);
    }
    let directory = Directory::new();
    let path = directory.path("kernel");
    fs::write(&path, content).unwrap();
    let file = File::open(path).unwrap();
    match find(&file) {
        Ok(Some(Kernel::Compressed(kernel))) => {
            let limit = ByteSize::from_bytes(u64::from(input.limit % (16 << 20)));
            check(&kernel, limit, &input.data, &data);
        }
        Ok(_) => {}
        Err(error) => assert_ne!(error.to_string(), ""),
    }
}

/// Decodes a kernel, and compares it with the output of another decoder. `bytes` is the compressed
/// data.
fn check(kernel: &CompressedKernel<'_>, limit: ByteSize, data: &Data<'_>, bytes: &[u8]) {
    let mut memory = Memory::default();
    let decoded = kernel.decode(&mut memory, limit);
    let memory = memory.0;
    assert!(memory.len() <= limit.as_usize());
    let header = kernel.header();
    let Ok(size) = decoded else {
        return;
    };
    assert_eq!(size.as_usize(), memory.len());
    if let Ok(header) = header {
        assert_eq!(header, memory[..HEADER_SIZE]);
    }
    if let Data::Frame(_) = data {
        assert!(memory == data.content());
    }
    if let Data::Blocks(_) = data {
        let mut expected = Vec::new();
        let read = StreamingDecoder::new(bytes)
            .map(|mut decoder| decoder.read_to_end(&mut expected).is_ok());
        assert!(!read.unwrap_or(false) || memory == expected);
    }
}
