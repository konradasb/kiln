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

use std::io;
use std::path::{Path, PathBuf};

use clap::Args;
use kiln_agent_protocol::{GuestConfiguration, NetworkConfiguration, ProgramInput, Start};
use kiln_error_codes::ErrorCode;
use kiln_image_store::{ImageSource, StoredImage};
use kiln_oci_image::{Architecture, Selection};
use kiln_spec::{DiskSpec, NetworkSpec, VmSpec, VsockSpec};

use crate::background::{BackgroundVm, Lifetime};
use crate::exec::{Streams, WhenTerminal};
use crate::failure::{Failure, host_failure};
use crate::image::{self, PullPolicy};
pub(crate) use attached::run_attached;
pub(crate) use boot_files::BootFiles;
use main_program::ProgramFlags;
pub(crate) use snapshot_files::{RestoredFiles, copy_saved_initramfs, save_initramfs};
pub(crate) use vm_files::VmFiles;

/// The ID of the root disk in the spec.
const ROOT_DISK: &str = "root";

/// The kernel arguments for guests from images, before those of the user. The console then carries
/// only the output of the program, and the messages of a kernel that cannot continue.
const KERNEL_ARGUMENTS: &str = "loglevel=1";

/// The extension of the vsock socket next to an exported initramfs.
const SOCKET_EXTENSION: &str = "vsock";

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
        let files = BootFiles::find(spec.boot.kernel.take())?;
        let image = self.stored_image()?;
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
        let vm_files = VmFiles::of(image::store_of_user()?, &name);
        put_image_into(&mut spec, &image.disk, &vm_files, purpose);
        spec.boot.kernel = Some(files.kernel);
        Ok(ImageVm {
            spec,
            initramfs,
            lifetime,
        })
    }

    /// Returns the image in the store. Downloads or imports it first if necessary.
    fn stored_image(&self) -> Result<StoredImage, Failure> {
        let image = self.image.as_deref().unwrap_or_default();
        let store = image::store_of_user()?;
        // No name of an image begins with these characters.
        if !image.starts_with(['/', '.']) {
            return image::find_or_pull(self.pull, &store, image);
        }
        let selection = Selection {
            name: None,
            architecture: Architecture::HOST,
        };
        let source = ImageSource::Path(image.into());
        Ok(image::import(&store, &source, &selection, None)?.image)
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

/// Adds the root disk, the initramfs and the vsock device to a spec.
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
    let arguments = spec.boot.extra_arguments.take();
    let arguments = arguments.map(|own| format!("{KERNEL_ARGUMENTS} {own}"));
    spec.boot.extra_arguments = Some(arguments.unwrap_or_else(|| KERNEL_ARGUMENTS.to_owned()));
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
    pub(crate) fn create(self) -> Result<BackgroundVm, Failure> {
        let files = self.files()?;
        let mut has_files = false;
        let created = BackgroundVm::create_with(self.spec, self.lifetime, || {
            files.write(Some(&self.initramfs))?;
            has_files = true;
            Ok(())
        });
        if created.is_err() && has_files {
            files.remove()?;
        }
        created
    }

    /// Writes the initramfs to a new file of the user, and returns the spec that refers to it. The
    /// vsock socket is next to the file, because a client of the API must specify its path.
    pub(crate) fn export(mut self, initramfs: &Path) -> Result<VmSpec, Failure> {
        VmFiles::create_parent()?;
        let path = std::path::absolute(initramfs);
        let path: io::Result<PathBuf> =
            path.and_then(|path| vm_files::write_private(&path, &self.initramfs).map(|()| path));
        let failed = |error| host_failure(&format!("to write {}", initramfs.display()), &error);
        let path = path.map_err(failed)?;
        if let Some(vsock) = &mut self.spec.vsock {
            let socket = || path.with_extension(SOCKET_EXTENSION);
            vsock.socket.get_or_insert_with(socket);
        }
        self.spec.boot.initramfs = Some(path);
        Ok(self.spec)
    }
}
