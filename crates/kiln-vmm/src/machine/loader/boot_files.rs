//! The boot files of a machine, and their placement in the guest memory.

use std::fs::File;
use std::os::fd::{AsFd, BorrowedFd};
use std::path::{Path, PathBuf};

use kiln_boot::{
    BootError, BootPlan, BootSources, EmbeddedParts, GuestImages, PreparedGuest, WithheldImages,
};
use kiln_hypervisor::Hypervisor;
use kiln_memory::GuestMemory;
use kiln_spec::{BootSpec, EmbeddedBoot, VmSpec};

use crate::machine::MachineError;
use crate::machine::architecture::Firmware;
use crate::machine::large_bar_window::LargeBarWindow;
use crate::machine::memory_layout::prefault;
use crate::machine::passed_files::PassedFiles;
use crate::regular_files::open_with_positions;

/// The boot files, and the parameters of the kernel.
pub(in crate::machine) struct BootFiles {
    /// The program that the first vCPU starts.
    first_program: FirstProgram,
    /// The path of this program in the spec, for errors.
    path: PathBuf,
    /// The initramfs of the spec. The kernel file can contain another one.
    initramfs: Option<File>,
    /// The kernel command line.
    arguments: String,
    /// The firmware tables.
    firmware: Firmware,
    /// The number of vCPUs in the spec.
    vcpu_count: u32,
    /// When the memory of the guest is allocated.
    allocation: Allocation,
}

/// The program that the first vCPU starts.
enum FirstProgram {
    /// A kernel.
    Kernel(File),
    /// UEFI firmware, which starts the boot loader of a disk.
    Firmware(File),
}

impl FirstProgram {
    /// Opens the kernel or the firmware of a spec.
    fn open(spec: &BootSpec, passed: &PassedFiles) -> Result<Self, MachineError> {
        let file = open(Self::path(spec), passed)?;
        Ok(match spec.firmware {
            Some(_) => Self::Firmware(file),
            None => Self::Kernel(file),
        })
    }

    /// Returns the path of the kernel or the firmware of a spec.
    fn path(spec: &BootSpec) -> &Path {
        let path = spec.firmware.as_deref().or(spec.kernel.as_deref());
        // A valid spec contains one of them.
        path.unwrap_or(Path::new(""))
    }

    /// Returns the kernel command line. A unified kernel image can contain a part of it. Firmware
    /// ignores the result.
    fn arguments(&self, spec: &VmSpec) -> Result<String, BootError> {
        let Self::Kernel(kernel) = self else {
            return Ok(spec.kernel_arguments());
        };
        let parts = EmbeddedParts::of(kernel)?;
        // An unused command line is not validated.
        let arguments = match spec.boot.arguments {
            Some(_) => None,
            None => parts.arguments()?,
        };
        Ok(spec.kernel_arguments_with(EmbeddedBoot {
            has_initramfs: parts.has_initramfs(),
            arguments: arguments.as_deref(),
        }))
    }

    /// Returns the file.
    fn file(&self) -> &File {
        match self {
            Self::Kernel(file) | Self::Firmware(file) => file,
        }
    }
}

/// When the host allocates the memory of a new guest.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Allocation {
    /// At the first use, also while the images are still being loaded.
    Lazy,
    /// At the first use. The images must be loaded before the guest starts, because the kernel
    /// cannot move data into reserved pages under a running guest.
    AfterImages,
    /// Before the guest starts.
    Complete,
}

impl Allocation {
    /// Returns when the memory is allocated for this spec.
    fn of(spec: &VmSpec) -> Self {
        // The kernel pins all pages for the PCI devices of the host. Several threads allocate them
        // faster than the kernel.
        let is_pinned = !spec.host_devices.is_empty();
        match spec.memory.huge_pages.reserved_size() {
            _ if spec.memory.prefault || is_pinned => Self::Complete,
            Some(_) => Self::AfterImages,
            None => Self::Lazy,
        }
    }
}

impl BootFiles {
    /// Returns all file descriptors.
    pub(in crate::machine) fn files(&self) -> impl Iterator<Item = BorrowedFd<'_>> {
        [Some(self.first_program.file()), self.initramfs.as_ref()]
            .into_iter()
            .flatten()
            .map(AsFd::as_fd)
    }

    /// Opens the boot files of a spec. `large_bars` are the addresses for large BARs. The firmware
    /// tables describe the interrupt controller of the hypervisor.
    pub(in crate::machine) fn open(
        spec: &VmSpec,
        passed: &PassedFiles,
        large_bars: Option<LargeBarWindow>,
        hypervisor: &dyn Hypervisor,
    ) -> Result<Self, MachineError> {
        let first_program = FirstProgram::open(&spec.boot, passed)?;
        let initramfs = spec.boot.initramfs.as_deref();
        let initramfs = initramfs.map(|path| open(path, passed)).transpose()?;
        Self::with(spec, first_program, initramfs, large_bars, hypervisor)
    }

    /// Returns the boot files of a spec like [`Self::open`]. The files are those that
    /// [`Self::files`] returns.
    #[cfg(target_os = "macos")]
    pub(in crate::machine) fn from_files(
        spec: &VmSpec,
        first_program: File,
        initramfs: Option<File>,
        large_bars: Option<LargeBarWindow>,
        hypervisor: &dyn Hypervisor,
    ) -> Result<Self, MachineError> {
        let first_program = if spec.boot.firmware.is_some() {
            FirstProgram::Firmware(first_program)
        } else {
            FirstProgram::Kernel(first_program)
        };
        Self::with(spec, first_program, initramfs, large_bars, hypervisor)
    }

    /// Returns the boot files of a spec, which are open.
    fn with(
        spec: &VmSpec,
        first_program: FirstProgram,
        initramfs: Option<File>,
        large_bars: Option<LargeBarWindow>,
        hypervisor: &dyn Hypervisor,
    ) -> Result<Self, MachineError> {
        let path = FirstProgram::path(&spec.boot);
        let arguments = first_program.arguments(spec);
        Ok(Self {
            initramfs,
            arguments: arguments.map_err(|error| with_path(error, path))?,
            first_program,
            path: path.to_owned(),
            firmware: Firmware::new(spec, large_bars.map(LargeBarWindow::addresses), hypervisor),
            vcpu_count: spec.cpu.count,
            allocation: Allocation::of(spec),
        })
    }

    /// Checks the files, and determines their addresses in the guest memory.
    pub(super) fn plan(&self, memory: &GuestMemory) -> Result<BootPlan<'_>, MachineError> {
        let kernel = match &self.first_program {
            FirstProgram::Kernel(kernel) => kernel,
            FirstProgram::Firmware(firmware) => {
                let plan = kiln_boot::plan_firmware(memory, firmware);
                return plan.map_err(|error| with_path(error, &self.path));
            }
        };
        let sources = BootSources {
            kernel,
            initramfs: self.initramfs.as_ref(),
            arguments: &self.arguments,
        };
        kiln_boot::plan(memory, &sources).map_err(|error| with_path(error, &self.path))
    }

    /// Returns the number of vCPUs in the spec of these files. The number can change later.
    pub(super) fn vcpu_count(&self) -> u32 {
        self.vcpu_count
    }

    /// Returns when the memory of the guest is allocated.
    pub(super) fn allocation(&self) -> Allocation {
        self.allocation
    }

    /// Writes all data except the images for a guest with this number of vCPUs, and returns the
    /// images, which must still be loaded.
    pub(super) fn write<'file>(
        &self,
        plan: BootPlan<'file>,
        memory: &GuestMemory,
        vcpu_count: u32,
    ) -> Result<PreparedGuest<'file>, MachineError> {
        self.firmware.write(plan, memory, vcpu_count)
    }
}

/// Makes accesses of the guest to unloaded images wait, and returns these images. If the memory or
/// the host does not support this, loads all images immediately and returns `None`.
///
/// A compressed kernel is neither loaded nor withheld. The caller must load these images in the
/// confined thread, because the decompression processes untrusted data.
pub(super) fn withhold<'file>(
    images: &GuestImages<'file>,
    memory: &GuestMemory,
    allocation: Allocation,
) -> Result<Option<WithheldImages<'file>>, MachineError> {
    if allocation == Allocation::Lazy && !images.has_compressed_kernel() {
        match images.withhold(memory) {
            Ok(images) => return Ok(Some(images)),
            Err(error) => {
                log::debug!("the guest starts after the load of all boot files: {error}");
            }
        }
    }
    if !images.has_compressed_kernel() {
        images.load(memory)?;
    }
    if allocation == Allocation::Complete {
        prefault(memory)?;
    }
    Ok(None)
}

/// Adds the path in a spec to an error of its kernel or firmware.
pub(in crate::machine) fn error_of_first_program(
    error: BootError,
    spec: &BootSpec,
) -> MachineError {
    with_path(error, FirstProgram::path(spec))
}

/// Adds the path of the kernel or the firmware to an error that this file causes.
fn with_path(error: BootError, path: &Path) -> MachineError {
    match error {
        BootError::ReadKernel { .. }
        | BootError::UnknownFormat
        | BootError::UnknownFirmwareFormat
        | BootError::InvalidKernel { .. }
        | BootError::UnsupportedKernel { .. }
        | BootError::UnsupportedPageSize { .. }
        | BootError::UnsupportedCompression { .. } => MachineError::FirstProgram {
            path: path.to_owned(),
            source: error,
        },
        _ => MachineError::Boot(error),
    }
}

/// Opens the kernel, the firmware or the initramfs.
fn open(path: &Path, passed: &PassedFiles) -> Result<File, MachineError> {
    let file = passed.duplicate(path).and_then(|file| match file {
        Some(file) => Ok(file.into()),
        None => open_with_positions(path),
    });
    file.map_err(|source| MachineError::OpenBootFile {
        path: path.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;

    use kiln_test_files::TestDirectory;

    use super::*;

    #[test]
    fn errors_of_the_kernel_contain_its_path() {
        let directory = TestDirectory::new("kernel-errors");
        let path = directory.join("vmlinux");
        fs::write(&path, [0; 4096]).unwrap();
        let spec = BootSpec {
            kernel: Some(path.clone()),
            ..BootSpec::default()
        };
        assert_eq!(FirstProgram::path(&spec), path);
        let error = with_path(BootError::UnknownFormat, &path);
        let expected = format!("{}: {}", path.display(), BootError::UnknownFormat);
        assert_eq!(error.to_string(), expected);
        // The path of the kernel does not explain an error of the arguments.
        let error = with_path(BootError::ZeroInArguments, &path);
        assert_eq!(error.to_string(), BootError::ZeroInArguments.to_string());

        let kernel = directory.join("");
        let spec = BootSpec {
            kernel: Some(kernel.clone()),
            ..BootSpec::default()
        };
        let error = FirstProgram::open(&spec, &PassedFiles::default());
        let error = error.err().unwrap().to_string();
        let expected = format!("cannot open {}: ", kernel.display());
        assert!(error.starts_with(&expected), "{error}");
    }
}
