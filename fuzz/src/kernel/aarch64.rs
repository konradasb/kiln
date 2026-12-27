//! The boot images and the boot parameters of an aarch64 guest.

use arbitrary::Arbitrary;
use kiln_boot::{BootError, BootPlan, PreparedGuest};
use kiln_device_tree::Hardware;
use kiln_memory::{GuestMemory, RamRange, aarch64_layout};
use kiln_units::ByteSize;

use super::Number;

/// The size of the header of an `Image`.
const HEADER_SIZE: usize = 64;

/// The boot parameters that do not depend on the images.
#[derive(Arbitrary, Debug)]
pub(super) struct Parameters {
    /// The number of vCPUs in the device tree.
    vcpu_count: u8,
    /// The random seed in the device tree.
    random_seed: [u8; 32],
}

impl Parameters {
    /// Writes the device tree to guest memory.
    pub(super) fn write<'file>(
        &self,
        plan: BootPlan<'file>,
        memory: &GuestMemory,
    ) -> Result<PreparedGuest<'file>, BootError> {
        let platform = kiln_vmm::platform(self.vcpu_count.into());
        let ram: Vec<_> = memory.boot_ranges().collect();
        let hardware = Hardware::DeviceTree {
            platform: &platform,
            memory: &ram,
        };
        plan.write(memory, hardware, self.random_seed)
    }
}

/// Returns the memory layout of a guest.
pub(super) fn layout(size: ByteSize) -> Vec<RamRange> {
    aarch64_layout(size)
}

/// A kernel image. The fuzzer does not have to discover the magic number of the format.
#[derive(Arbitrary, Debug)]
pub(super) enum Kernel<'data> {
    /// Arbitrary bytes.
    Any(&'data [u8]),
    /// A file in the format `Image`.
    Image(Image<'data>),
    /// A compressed file in the format `Image`.
    Compressed(Image<'data>),
}

/// A valid or almost valid `Image`.
#[derive(Arbitrary, Debug)]
pub(super) struct Image<'data> {
    /// The first instructions.
    code: [u8; 8],
    /// The offset from a 2 MiB boundary.
    offset: Number,
    /// The size in memory.
    memory_size: Number,
    /// The flags.
    flags: u8,
    /// The bytes after the header.
    data: &'data [u8],
    /// Whether these bytes are repeated, so that the kernel spans several huge pages.
    is_large: bool,
}

impl Image<'_> {
    /// Returns the content of the file.
    fn content(&self) -> Vec<u8> {
        let mut content = self.code.to_vec();
        for number in [
            self.offset.value(),
            self.memory_size.value(),
            self.flags.into(),
        ] {
            content.extend(number.to_le_bytes());
        }
        content.extend([0; 24]);
        content.extend(b"ARM\x64\0\0\0\0");
        assert_eq!(content.len(), HEADER_SIZE);
        if self.is_large && !self.data.is_empty() {
            const LARGE: usize = 5 << 20;
            content.extend(self.data.repeat(LARGE.div_ceil(self.data.len())));
        } else {
            content.extend(self.data);
        }
        content
    }
}

impl Kernel<'_> {
    /// Returns the content of the file.
    pub(super) fn content(&self) -> Vec<u8> {
        match self {
            Self::Any(content) => content.to_vec(),
            Self::Image(image) => image.content(),
            Self::Compressed(image) => kiln_compressed_kernel::files::gzip(&image.content()),
        }
    }
}

/// Returns an `Image` with this guest code.
pub(crate) fn kernel_with_code(code: &[u8]) -> Vec<u8> {
    let image = Image {
        // A branch over the header.
        code: [0x10, 0, 0, 0x14, 0, 0, 0, 0],
        offset: Number::Small(0),
        memory_size: Number::Pages(1),
        flags: 0,
        data: code,
        is_large: false,
    };
    image.content()
}
