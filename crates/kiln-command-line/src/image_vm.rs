//! VMs from container images.
//!
//! The arguments of a command select an image and change its configuration, like those of
//! `docker run`. The result is an ordinary spec: the disk of the image with an overlay, the default
//! kernel, and an initramfs that contains the guest agent and the configuration of the guest. The
//! process of the VM does not know that the disk was an image.

mod attached;
mod boot_files;
mod initramfs;
mod main_program;
mod snapshot_files;
mod vm_files;

use std::fs::File;
use std::path::Path;

use clap::Args;
use kiln_agent_protocol::{GuestConfiguration, NetworkConfiguration, ProgramInput, Start};
use kiln_error_codes::ErrorCode;
use kiln_image_store::{ImageLock, ImageSource, ImageStore, StoredImage};
use kiln_oci_image::{Architecture, Selection};
use kiln_spec::{DiskSpec, NetworkSpec, VmSpec, VsockSpec};
use kiln_unified_kernel::{FilePart, UnifiedKernel, UnifiedKernelError};

use crate::background::{BackgroundVm, CreatedVm, Lifetime};
use crate::deferred_signals::DeferredSignals;
use crate::exec::{Streams, WhenTerminal};
use crate::failure::{Failure, host_failure};
use crate::image::{self, PullPolicy};
use crate::vm_description::complete;
pub(crate) use attached::run_attached;
pub(crate) use boot_files::BootFiles;
use main_program::ProgramFlags;
pub(crate) use snapshot_files::{InitramfsCopy, RestoredFiles, copy_saved_initramfs};
pub(crate) use vm_files::VmFiles;

/// The ID of the root disk in the spec.
const ROOT_DISK: &str = "root";

/// The kernel arguments for guests from images, before those of the user. The console then carries
/// only the output of the program, and the messages of a kernel that cannot continue.
const KERNEL_ARGUMENTS: &str = "loglevel=1";

/// The extension of the vsock socket next to an exported initramfs.
const SOCKET_EXTENSION: &str = "vsock";

/// The maximum number of searches for an image that other commands remove.
const MAX_SEARCHES: u32 = 5;

/// The maximum size of a host name in Linux, in bytes.
const MAX_HOST_NAME: usize = 64;

/// The arguments for a VM from a container image.
#[derive(Debug, Args)]
#[command(next_help_heading = "Container image options")]
pub(crate) struct ImageArguments {
    /// Container image to start: a name such as `alpine` or `ghcr.io/example/app:1`, a digest from
    /// `kiln image list`, or the path of an archive or an OCI layout, which begins with `/` or `.`.
    #[arg(value_name = "IMAGE", index = 1)]
    image: Option<String>,
    /// Program and its arguments, instead of the command of the image. They are not interpreted by
    /// a shell.
    #[arg(
        value_name = "COMMAND",
        index = 2,
        requires = "image",
        trailing_var_arg = true,
        allow_hyphen_values = true
    )]
    command: Vec<String>,
    /// When to download the image from its registry: if the store does not contain it (`missing`),
    /// if the registry has a newer one (`always`), or `never`.
    #[arg(
        long,
        value_enum,
        value_name = "WHEN",
        default_value = "missing",
        requires = "image"
    )]
    pull: PullPolicy,
    /// The changes to the configuration of the image.
    #[command(flatten)]
    program: ProgramFlags,
    /// Host name of the guest [default: the name of the VM].
    #[arg(long, value_name = "NAME", requires = "image")]
    hostname: Option<String>,
}

/// The arguments for the input and output of a program in the foreground.
#[derive(Debug, Args)]
#[command(next_help_heading = "Container image options")]
pub(crate) struct StreamArguments {
    /// Allocate a terminal in the guest. `auto` does so if the VM runs in the foreground, and
    /// standard input and output are a terminal. Without a value, the option means `always`.
    #[arg(
        short,
        long,
        value_enum,
        value_name = "WHEN",
        num_args = 0..=1,
        require_equals = true,
        default_missing_value = "always",
        default_value = "auto",
        requires = "image"
    )]
    terminal: WhenTerminal,
    /// Do not forward standard input to the program.
    #[arg(long, requires = "image")]
    no_input: bool,
    /// Keep the input of a background program open for `kiln attach`. In the foreground, Kiln
    /// always forwards standard input.
    #[arg(short, long, requires = "image", conflicts_with = "no_input")]
    interactive: bool,
}

impl StreamArguments {
    /// Returns the streams of the program.
    pub(crate) fn streams(&self) -> Streams {
        Streams::new(self.terminal, self.no_input)
    }

    /// Returns the input of a program in the background, which has no streams.
    pub(crate) fn background_input(&self) -> ProgramInput {
        if self.terminal == WhenTerminal::Always {
            ProgramInput::Terminal
        } else if self.interactive {
            ProgramInput::Pipe
        } else {
            ProgramInput::Closed
        }
    }
}

/// A VM from an image that does not exist yet.
#[derive(Debug)]
pub(crate) struct ImageVm {
    /// The spec, with the paths of the files that [`ImageVm::create`] writes.
    spec: VmSpec,
    /// The content of the initramfs.
    initramfs: Vec<u8>,
    /// The lifetime of its process.
    lifetime: Lifetime,
    /// Keeps the image in the store until the VM is recorded.
    image_lock: ImageLock,
}

/// The purpose of a VM.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Purpose {
    /// The program starts with the VM, and writes to the console. The changes of the root disk
    /// remain until the VM is removed, so that it can be stopped and started again. Clients can
    /// attach to the program, and use this input.
    Background(ProgramInput),
    /// The program waits for this process, and has a connection to these streams. The changes of
    /// the root disk are discarded.
    Foreground(Streams),
    /// Another program creates the VM from its spec, and decides where the changes go. By default,
    /// they are discarded.
    Export,
}

impl ImageArguments {
    /// Returns whether the arguments select an image.
    pub(crate) fn has_image(&self) -> bool {
        self.image.is_some()
    }

    /// Plans the VM for the image. `spec` is the description of the VM by the user, and has a name.
    ///
    /// The image is downloaded or imported here, for which this process must not have other
    /// threads.
    pub(crate) fn plan(&self, mut spec: VmSpec, purpose: Purpose) -> Result<ImageVm, Failure> {
        if spec.boot.initramfs.is_some() {
            return Err(Failure {
                code: ErrorCode::InvalidValue,
                detail: "a VM from a container image cannot have another initramfs, because its \
                         init process is in the initramfs of Kiln"
                    .to_owned(),
                fix: Some("remove `--initramfs` or `boot.initramfs`".to_owned()),
            });
        }
        // The download of the image can take minutes.
        spec.check_name()?;
        let files = BootFiles::find(spec.boot.kernel.take())?;
        let store = image::store_of_user()?;
        let (image, image_lock) = locked(&store, || self.stored_image(&store))?;
        let name = spec.name.clone().unwrap_or_default();
        let mut program = self.program.apply_to(&image.configuration, &self.command)?;
        let (start, lifetime) = match purpose {
            Purpose::Foreground(_) => (Start::WhenAttached, Lifetime::OfParent),
            Purpose::Background(_) | Purpose::Export => (Start::Immediately, Lifetime::OfVm),
        };
        let (has_terminal, input) = match purpose {
            Purpose::Foreground(streams) => (streams.has_terminal, ProgramInput::Closed),
            Purpose::Background(input) => (input == ProgramInput::Terminal, input),
            Purpose::Export => (false, ProgramInput::Closed),
        };
        if has_terminal {
            main_program::add_terminal_kind(&mut program);
        }
        let guest = GuestConfiguration {
            program,
            start,
            input,
            host_name: self.host_name(&name)?,
            network: network_of(&spec),
        };
        let initramfs = initramfs::archive(&files.agent, &guest)?;
        let vm_files = VmFiles::of(store, &name);
        spec.boot.kernel = Some(files.kernel);
        put_image_into(&mut spec, &image.disk, &vm_files, purpose);
        Ok(ImageVm {
            spec,
            initramfs,
            lifetime,
            image_lock,
        })
    }

    /// Returns the image in the store. Downloads or imports it first if necessary.
    fn stored_image(&self, store: &ImageStore) -> Result<StoredImage, Failure> {
        let image = self.image.as_deref().unwrap_or_default();
        // No name of an image begins with these characters.
        if !image.starts_with(['/', '.']) {
            let found = image::find_or_pull(self.pull, store, image);
            return found.map_err(|failure| for_local_file(failure, image));
        }
        let selection = Selection {
            name: None,
            architecture: Architecture::HOST,
        };
        let source = ImageSource::Path(image.into());
        Ok(image::import(store, &source, &selection, None)?.image)
    }

    /// Returns the host name of the guest.
    fn host_name(&self, vm_name: &str) -> Result<String, Failure> {
        let Some(name) = &self.hostname else {
            // The names of VMs can be longer.
            return Ok(vm_name.chars().take(MAX_HOST_NAME).collect());
        };
        let is_valid = |byte: u8| byte.is_ascii_alphanumeric() || b"-.".contains(&byte);
        if name.is_empty() || name.len() > MAX_HOST_NAME || !name.bytes().all(is_valid) {
            return Err(Failure {
                code: ErrorCode::InvalidValue,
                detail: format!("`{name}` is not a valid host name"),
                fix: Some(format!(
                    "use up to {MAX_HOST_NAME} letters, digits, hyphens and dots"
                )),
            });
        }
        Ok(name.clone())
    }
}

/// Returns the image from `find`, and a lock that keeps it in the store. If another command removes
/// the image before it is locked, searches again, which can download it again.
fn locked(
    store: &ImageStore,
    find: impl Fn() -> Result<StoredImage, Failure>,
) -> Result<(StoredImage, ImageLock), Failure> {
    for _ in 0..MAX_SEARCHES {
        let image = find()?;
        if let Some(lock) = store.lock(&image)? {
            return Ok((image, lock));
        }
    }
    Err(Failure {
        code: ErrorCode::ContainerImageNotFound,
        detail: "another command removes the image again and again".to_owned(),
        fix: None,
    })
}

/// Replaces the fix for an unavailable image if its name is that of a file in the current
/// directory.
fn for_local_file(failure: Failure, image: &str) -> Failure {
    let path = Path::new(image);
    if !path.exists() {
        return failure;
    }
    let extension = path.extension().unwrap_or_default();
    let is_spec = path.is_file() && (extension == "toml" || extension == "json");
    Failure {
        fix: Some(if is_spec {
            format!("use `--file {image}` for a VM from this spec file")
        } else {
            format!("use `./{image}` for an image from this file or directory")
        }),
        ..failure
    }
}

/// Returns whether a kernel file is a unified kernel image with a kernel command line. The VMM
/// reports an unreadable file.
fn has_command_line(kernel: &Path) -> bool {
    let has_part = |file: &File| {
        let image = UnifiedKernel::find(FilePart::whole(file)?)?;
        Ok::<_, UnifiedKernelError>(image.is_some_and(|image| image.has_arguments()))
    };
    File::open(kernel).is_ok_and(|file| has_part(&file).unwrap_or(false))
}

/// Adds the root disk, the initramfs and the vsock device to a spec with a kernel.
fn put_image_into(spec: &mut VmSpec, image: &Path, files: &VmFiles, purpose: Purpose) {
    let mut disk = DiskSpec::new(image);
    disk.id = Some(ROOT_DISK.to_owned());
    match purpose {
        Purpose::Background(_) => disk.overlay = Some(files.overlay()),
        Purpose::Foreground(_) | Purpose::Export => {
            disk.temporary_overlay = Some(files.parent());
        }
    }
    // The init process expects the root disk as the first one.
    spec.disks.insert(0, disk);
    spec.boot.initramfs = Some(files.initramfs());
    let extra = spec.boot.extra_arguments.take();
    let kernel = spec.boot.kernel.as_deref();
    if spec.boot.arguments.is_none() && kernel.is_some_and(has_command_line) {
        // Without explicit arguments, the guest would also get the command line in the file. That
        // command line is for the root file system and the init process of another system. An
        // `rdinit=` in it would replace the init process of Kiln. With other kernels, Kiln still
        // generates the arguments at each start, because they depend on the spec.
        spec.boot.arguments = Some(spec.kernel_arguments());
    }
    let extra = extra.map(|own| format!("{KERNEL_ARGUMENTS} {own}"));
    spec.boot.extra_arguments = Some(extra.unwrap_or_else(|| KERNEL_ARGUMENTS.to_owned()));
    // Several VMs can have the same address, because Kiln connects them to different sockets.
    spec.vsock.get_or_insert_with(VsockSpec::default);
}

/// Returns the configuration of the network card whose address Kiln determines, if there is one.
fn network_of(spec: &VmSpec) -> Option<NetworkConfiguration> {
    let position = spec.position_of_addressed_network()?;
    Some(NetworkConfiguration {
        interface: format!("eth{position}"),
        address: NetworkSpec::GUEST_ADDRESS,
        prefix: NetworkSpec::PREFIX,
        gateway: NetworkSpec::GATEWAY,
    })
}

impl ImageVm {
    /// Returns the files of the VM.
    fn files(&self) -> Result<VmFiles, Failure> {
        let name = self.spec.name.as_deref().unwrap_or_default();
        Ok(VmFiles::of(image::store_of_user()?, name))
    }

    /// Writes the files of the VM, and creates it as a background VM without starting it.
    pub(crate) fn create(self) -> Result<CreatedVm, Failure> {
        // The signals stay blocked until the files are removed.
        let signals = DeferredSignals::block()?;
        let files = self.files()?;
        // From its record on, `kiln image remove` knows that the VM needs the image.
        let _image_lock = self.image_lock;
        let created = BackgroundVm::create_with(self.spec, self.lifetime, || {
            files.write(Some(&self.initramfs))?;
            // The process of the VM inherits the lock, and this process releases it on return.
            let lock = match self.lifetime {
                Lifetime::OfParent => files.lock_for_child_process(),
                Lifetime::OfVm => None,
            };
            Ok(|| {
                drop(lock);
                files.remove_after_failure();
            })
        });
        Ok(created?.with_signals(signals))
    }

    /// Writes the initramfs to a new file of the user, and returns the spec that refers to it. The
    /// vsock socket is next to the file, because a client of the API must specify its path. An
    /// invalid spec leaves no file.
    pub(crate) fn export(mut self, initramfs: &Path) -> Result<VmSpec, Failure> {
        let failed = |error| host_failure(&format!("to write {}", initramfs.display()), &error);
        let path = std::path::absolute(initramfs).map_err(failed)?;
        if let Some(vsock) = &mut self.spec.vsock {
            let socket = || path.with_extension(SOCKET_EXTENSION);
            vsock.socket.get_or_insert_with(socket);
        }
        self.spec.boot.initramfs = Some(path.clone());
        complete(&mut self.spec, None)?;
        VmFiles::create_parent()?;
        vm_files::write_private(&path, &self.initramfs).map_err(failed)?;
        Ok(self.spec)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;

    use clap::Parser;
    use kiln_oci_image::ImageConfiguration;
    use kiln_spec::EmbeddedBoot;
    use kiln_test_files::{TestDirectory, unused_path};
    use kiln_unified_kernel::files::efi_program;
    use serde_json::json;

    use super::*;

    /// A program with only these arguments.
    #[derive(Debug, Parser)]
    struct Program {
        /// The arguments.
        #[command(flatten)]
        image: ImageArguments,
    }

    /// The kernel command line in the unified kernel image.
    const OTHER: &str = "root=UUID=1 rdinit=/other";

    /// Returns a spec of a VM from an image with this kernel file.
    fn spec_with_kernel(content: &[u8], arguments: Option<&str>, extra: Option<&str>) -> VmSpec {
        let kernel = unused_path("image-kernel");
        fs::write(&kernel, content).unwrap();
        let mut spec = VmSpec::default();
        spec.boot.kernel = Some(kernel.clone());
        spec.boot.arguments = arguments.map(str::to_owned);
        spec.boot.extra_arguments = extra.map(str::to_owned);
        let files = VmFiles::of(ImageStore::new("/images".into()), "web");
        put_image_into(&mut spec, Path::new("/disk"), &files, Purpose::Export);
        fs::remove_file(kernel).unwrap();
        spec
    }

    /// Returns the kernel command line of a VM from an image whose kernel is in a unified kernel
    /// image. `arguments` and `extra` are the choices of the user.
    fn command_line(arguments: Option<&str>, extra: Option<&str>) -> String {
        let kernel = efi_program(
            b"MZ",
            &[(".linux", b"kernel"), (".cmdline", OTHER.as_bytes())],
        );
        let spec = spec_with_kernel(&kernel, arguments, extra);
        spec.kernel_arguments_with(EmbeddedBoot {
            has_initramfs: true,
            arguments: Some(OTHER),
        })
    }

    #[test]
    fn the_command_line_in_a_kernel_file_is_not_used() {
        let own = command_line(None, None);
        assert!(own.starts_with("console=ttyS0 reboot=k panic=1"), "{own}");
        assert!(own.ends_with(" loglevel=1"), "{own}");
        assert!(!own.contains("root=") && !own.contains("rdinit="), "{own}");
    }

    #[test]
    fn the_name_of_a_vm_is_checked_before_the_download() {
        let arguments = ["run", "--pull", "never", "alpine"];
        let image = Program::try_parse_from(arguments).unwrap().image;
        let spec = VmSpec {
            name: Some("a:b".to_owned()),
            ..VmSpec::default()
        };
        let failure = image.plan(spec, Purpose::Export).unwrap_err();
        assert_eq!(failure.code, ErrorCode::InvalidValue);
        assert!(failure.detail.starts_with("`name`:"), "{}", failure.detail);
    }

    #[test]
    fn an_image_that_another_command_removes_is_searched_again() {
        let directory = TestDirectory::new("removed-image");
        let store = ImageStore::new(directory.to_path_buf());
        let disk = directory.join(format!("sha256-{}-v1.ext4", "0".repeat(64)));
        let configuration = ImageConfiguration::default();
        let record = json!({ "size": 0, "imported": "", "configuration": configuration });
        let record = record.to_string();
        let searches = Cell::new(0);
        let find = || {
            searches.set(searches.get() + 1);
            fs::write(&disk, "").unwrap();
            fs::write(disk.with_extension("json"), &record).unwrap();
            let image = store.find("0000").map_err(Failure::from);
            if searches.get() < 3 {
                fs::remove_file(&disk).unwrap();
            }
            image
        };
        let (image, _lock) = locked(&store, find).unwrap();
        assert_eq!((searches.get(), &image.disk), (3, &disk));
        let removed = store.remove("0000", |_| Ok::<_, Failure>(None));
        assert_eq!(removed.unwrap_err().code, ErrorCode::ContainerImageInUse);
    }

    #[test]
    fn a_local_file_has_another_fix_than_a_missing_image() {
        let unknown = Failure::of(ErrorCode::ContainerImageNotFound, &"unknown", None);
        let files = TestDirectory::new("local-files");
        fs::write(files.join("vm.toml"), "").unwrap();
        fs::create_dir(files.join("image")).unwrap();
        for (name, option) in [
            ("vm.toml", Some("--file ")),
            ("image", Some("./")),
            ("alpine", None),
        ] {
            let image = files.join(name).display().to_string();
            let fix = for_local_file(unknown.clone(), &image).fix;
            let is_expected = match option {
                Some(option) => fix
                    .as_ref()
                    .is_some_and(|fix| fix.starts_with(&format!("use `{option}{image}`"))),
                None => fix.is_none(),
            };
            assert!(is_expected, "{image}: {fix:?}");
        }
    }

    /// The arguments for memory hotplug, for example, depend on a later change of the spec.
    #[test]
    fn kiln_generates_the_arguments_of_other_kernels_at_each_start() {
        let without = efi_program(b"MZ", &[(".linux", b"kernel")]);
        for kernel in [&b"kernel"[..], &without] {
            assert_eq!(spec_with_kernel(kernel, None, None).boot.arguments, None);
        }
    }

    #[test]
    fn the_user_can_replace_and_extend_the_kernel_arguments() {
        let extended = command_line(None, Some("quiet"));
        assert_eq!(extended, format!("{} quiet", command_line(None, None)));
        let replaced = command_line(Some("console=hvc0"), Some("quiet"));
        assert_eq!(replaced, "console=hvc0 loglevel=1 quiet");
    }
}
