//! Files with a compressed kernel.

use std::fs::{self, File};
use std::io::{self, Read};

use arbitrary::Arbitrary;
use kiln_compressed_kernel::{CompressedKernel, Destination, HEADER_SIZE, Kernel, files, find};
use kiln_test_files::TestDirectory;
use kiln_unified_kernel::files::efi_program;
use kiln_unified_kernel::{FilePart, UnifiedKernel};
use kiln_units::ByteSize;
use ruzstd::decoding::StreamingDecoder;
use ruzstd::encoding::{CompressionLevel, compress_to_vec};

/// A file, and the maximum size of the kernel.
#[derive(Arbitrary, Debug)]
struct Input<'data> {
    /// The compressed data.
    data: Data<'data>,
    /// The EFI program around the data.
    program: Program,
    /// The unified kernel image that contains the file, if there is one.
    image: Option<Image<'data>>,
    /// The maximum size of the kernel, up to 16 MiB.
    limit: u32,
}

/// The other contents of a unified kernel image.
#[derive(Arbitrary, Debug)]
struct Image<'data> {
    /// The initramfs.
    initramfs: &'data [u8],
    /// The kernel command line.
    arguments: &'data [u8],
    /// The command line of a profile.
    profile: Option<&'data [u8]>,
    /// A position in the headers, and the bytes that replace those of a valid file.
    damage: Option<(u8, [u8; 4])>,
}

impl Image<'_> {
    /// Returns the file with this kernel.
    fn content(&self, kernel: &[u8]) -> Vec<u8> {
        let mut sections = vec![
            (".linux", kernel),
            (".initrd", self.initramfs),
            (".cmdline", self.arguments),
        ];
        if let Some(arguments) = self.profile {
            sections.extend([(".profile", &b"ID=main"[..]), (".cmdline", arguments)]);
        }
        let mut content = efi_program(b"MZ", &sections);
        if let Some((position, bytes)) = self.damage {
            let end = content.len();
            let start = usize::from(position).min(end);
            for (to, from) in content[start..].iter_mut().zip(bytes) {
                *to = from;
            }
        }
        content
    }

    /// Finds the sections in the file, and compares them with the contents of an undamaged image.
    fn check(&self, file: &File, kernel: &[u8]) {
        let whole = FilePart::whole(file).unwrap();
        let Ok(Some(image)) = UnifiedKernel::find(whole) else {
            assert!(self.damage.is_some());
            return;
        };
        // A read within the bounds of the file does not fail.
        let read = |part: FilePart<'_>| {
            let mut content = Vec::new();
            part.reader().read_to_end(&mut content).unwrap();
            assert_eq!(content.len(), part.size().as_usize());
            content
        };
        let found = read(image.kernel());
        let initramfs = image.initramfs().map_or_default(read);
        if self.damage.is_none() {
            assert!(found == kernel);
            assert!(initramfs == self.initramfs);
        }
        if let Ok(Some(arguments)) = image.arguments() {
            assert_eq!(arguments, arguments.trim_matches(' '));
            assert!(!arguments.contains(|character: char| character.is_ascii_control()));
        }
    }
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
    let kernel = match input.program {
        Program::None => data.clone(),
        Program::Gzip => files::zboot("gzip", &data),
        Program::Zstandard => files::zboot("zstd", &data),
        Program::Other => files::zboot("lzma", &data),
    };
    let image = input.image.as_ref();
    let content = image.map_or_else(|| kernel.clone(), |image| image.content(&kernel));
    let directory = TestDirectory::new("fuzz");
    let path = directory.join("kernel");
    fs::write(&path, content).unwrap();
    let file = File::open(path).unwrap();
    if let Some(image) = image {
        image.check(&file, &kernel);
    }
    // A valid frame must be recognised and decoded, unless the file is too small for a kernel, or
    // has the magic number of an uncompressed one. A changed boot image can hide it.
    let is_named = matches!(input.program, Program::None | Program::Zstandard);
    let has_header = kernel.len() >= HEADER_SIZE && !kernel[56..].starts_with(b"ARM\x64");
    let is_kernel = is_named && image.is_none() && has_header;
    let is_valid = is_kernel && matches!(input.data, Data::Frame(_));
    match find(&file) {
        Ok(Some(Kernel::Compressed(kernel))) => {
            let limit = ByteSize::from_bytes(u64::from(input.limit % (16 << 20)));
            let is_decoded = check(&kernel, limit, &input.data, &data);
            let fits = input.data.content().len() <= limit.as_usize();
            assert!(is_decoded || !is_valid || !fits, "a valid frame is refused");
        }
        Ok(_) => assert!(!is_valid, "a valid frame is not recognised"),
        Err(error) => assert_ne!(error.to_string(), ""),
    }
}

/// Decodes a kernel, and compares it with the output of another decoder. `bytes` is the compressed
/// data. Returns whether the decoder has accepted it.
fn check(kernel: &CompressedKernel<'_>, limit: ByteSize, data: &Data<'_>, bytes: &[u8]) -> bool {
    let mut memory = Memory::default();
    let decoded = kernel.decode(&mut memory, limit);
    let memory = memory.0;
    assert!(memory.len() <= limit.as_usize());
    let header = kernel.header();
    let Ok(size) = decoded else {
        return false;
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
    true
}
