//! `kiln image`: the container images from which VMs can start.

mod pull;
mod users;

use std::io::{self, IsTerminal, Write};
use std::path::{Path, PathBuf};

use clap::{ArgGroup, Args, Subcommand};
use kiln_error_codes::ErrorCode;
use kiln_image_store::{ImageSource, ImageStore, Imported, StoreError, StoredImage};
use kiln_oci_image::{Architecture, Digest, ImageReference, Selection};
use kiln_units::ByteSize;
use serde::Serialize;

use crate::Error;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::image_vm::{ImageArguments, Purpose};
use crate::open_file_limit::raise_open_file_limit;
use crate::output_format::{Format, write_document, write_rows};
use crate::terminal_text::{escape, escape_line};
use crate::vm_description::VmDescription;
use pull::Pull;
pub(crate) use pull::{PullPolicy, find_or_pull};
use users::DiskUsers;

/// The number of digits of a digest in the table. Docker shows as many.
const SHORT_DIGEST: usize = 12;

/// The arguments of `kiln image`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln image pull alpine
  kiln image list
  kiln image remove alpine

Kiln converts an image to a disk with an ext4 file system, and stores one disk for each image in
~/.local/share/kiln/images. For root, the directory is /var/lib/kiln/images. KILN_IMAGES selects
another one.")]
pub(crate) struct Images {
    /// The subcommand.
    #[command(subcommand)]
    command: Command,
}

/// The subcommands of `kiln image`.
#[derive(Debug, Subcommand)]
enum Command {
    /// Download an image from a registry.
    Pull(Pull),
    /// Import an image from an archive or a directory.
    Import(Import),
    /// List the images.
    List(List),
    /// Remove images.
    Remove(Remove),
    /// Print the spec of a VM from an image, for the API and the SDKs.
    Spec(Box<Spec>),
}

/// The arguments of `kiln image import`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln image import image.tar
  docker save alpine | kiln image import -
  kiln image import --name app:1 ./layout

SOURCE is an archive of `docker save`, or an archive or a directory with an OCI layout, which
`skopeo copy` and `docker buildx build --output type=oci` create. An archive can be compressed with
gzip or zstd.

An image cannot have a name with the digest of another image. The command ignores such names in the
source, and refuses one from `--name`.

The command prints the names of the image, or its digest if it has none. If the store already
contains the image, only its names change. If Ctrl-C interrupts the import, no new file remains.")]
struct Import {
    /// Archive or directory with the image, or `-` for standard input.
    source: PathBuf,
    /// Name for the image, in place of the names in the source.
    #[arg(long)]
    name: Option<ImageReference>,
    /// Name or digest of the image to import, if the source contains several.
    #[arg(long, value_name = "NAME")]
    select: Option<String>,
}

/// The arguments of `kiln image list`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln image list
  kiln image list --output json | jq -r '.images[].disk'

SIZE is the storage that the disk of the image occupies. In the JSON output, this is `storage`, and
`size` is the size of the disk for the guest, including its free space.")]
struct List {
    /// Output format.
    #[arg(short, long, value_enum, default_value = "table")]
    output: Format,
}

/// The arguments of `kiln image remove`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln image remove alpine
  kiln image remove postgres:17 4b7ce07002c6

If an image has several names, a name removes only this name. A digest, or its first digits, removes
the image with all its names.

The command refuses to remove an image that a VM uses, even if the VM has stopped. Kiln does not know
which snapshots need an image. The same version of Kiln creates exactly the same disk from the same
image again.")]
struct Remove {
    /// Names or digests of images.
    #[arg(required = true, value_name = "IMAGE")]
    images: Vec<String>,
}

/// The arguments of `kiln image spec`.
#[derive(Debug, Args)]
#[command(
    group(ArgGroup::new("source").arg("image").required(true)),
    after_help = "\
Examples:
  kiln image spec --write-initramfs web.cpio --memory 1GiB nginx > web.json
  kiln run --file web.json --detach

The command writes the initramfs, which contains the guest agent and the configuration of the program,
and prints the spec of a VM that uses it. The options are those of `kiln run`. The initramfs contains
the environment of the program, so only the current user can read it.

The guest discards the changes of its root disk when it stops. Replace `temporary_overlay` with
`overlay` in the spec to keep them.")]
struct Spec {
    /// Path of the new initramfs.
    #[arg(long, value_name = "FILE")]
    write_initramfs: PathBuf,
    /// The VM.
    #[command(flatten)]
    description: VmDescription,
    /// The image and the program.
    #[command(flatten)]
    image: ImageArguments,
}

/// The JSON output of `kiln image list`.
#[derive(Debug, Serialize)]
struct ImageList {
    /// The images.
    images: Vec<ListedImage>,
}

/// An image in the JSON output.
#[derive(Debug, Serialize)]
struct ListedImage {
    /// The complete names.
    names: Vec<ImageReference>,
    /// The digest of the image.
    digest: Digest,
    /// The path of the disk.
    disk: PathBuf,
    /// The size of the disk, including its free space.
    size: ByteSize,
    /// The storage that the disk occupies.
    storage: ByteSize,
    /// The time of the import.
    imported: String,
}

impl Images {
    /// Runs the subcommand.
    pub(crate) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let store = store_of_user()?;
        match &self.command {
            Command::Pull(pull) => pull.run(&store, output),
            Command::Import(import) => import.run(&store, output),
            Command::List(list) => list.run(&store, output),
            Command::Remove(remove) => remove.run(&store),
            Command::Spec(spec) => spec.run(output),
        }
    }
}

impl Import {
    /// Imports the image, and prints its names.
    fn run(&self, store: &ImageStore, output: &mut dyn Write) -> Result<(), Error> {
        let source = if self.source.as_os_str() == "-" {
            if io::stdin().is_terminal() {
                return Err(Error::Failure(Failure {
                    code: ErrorCode::ContainerImageNotUsable,
                    detail: "standard input is a terminal, and not an archive".to_owned(),
                    fix: Some("run `docker save NAME | kiln image import -`".to_owned()),
                }));
            }
            ImageSource::StandardInput
        } else {
            ImageSource::Path(self.source.clone())
        };
        let selection = Selection {
            name: self.select.clone(),
            architecture: Architecture::HOST,
        };
        let imported = import(store, &source, &selection, self.name.as_ref())?;
        write_names(output, &imported)?;
        Ok(())
    }
}

/// Prints the names of a new image, or its digest if it has none.
fn write_names(output: &mut dyn Write, imported: &Imported) -> io::Result<()> {
    for name in &imported.names {
        writeln!(output, "{}", name.familiar())?;
    }
    if imported.names.is_empty() {
        writeln!(output, "{}", imported.image.digest)?;
    }
    Ok(())
}

impl List {
    /// Prints the images.
    fn run(&self, store: &ImageStore, output: &mut dyn Write) -> Result<(), Error> {
        let images = store.images().map_err(|error| failure(&error))?;
        match self.output {
            Format::Table => write_table(output, &images)?,
            Format::Json => {
                let images = images.into_iter().map(ListedImage::from).collect();
                write_document(output, &ImageList { images })?;
            }
        }
        Ok(())
    }
}

impl Remove {
    /// Removes the images. If one cannot be removed, continues with the others.
    fn run(&self, store: &ImageStore) -> Result<(), Error> {
        // A VM whose record is unreadable concerns all images, and is reported once.
        DiskUsers::find(store)?;
        // Another command can create a VM at any time, so each removal searches again.
        let user_of = |disk: &Path| Ok::<_, Failure>(DiskUsers::find(store)?.of(disk));
        let results = self.images.iter().map(|image| store.remove(image, user_of));
        Error::unless_empty(results.filter_map(Result::err).collect())
    }
}

impl Spec {
    /// Writes the initramfs, and prints the spec.
    fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let vm = self.image.plan(self.description.spec()?, Purpose::Export)?;
        write_document(output, &vm.export(&self.write_initramfs)?)?;
        Ok(())
    }
}

/// Imports an image. A signal such as Ctrl-C ends this process only after the incomplete files have
/// been removed.
pub(crate) fn import(
    store: &ImageStore,
    source: &ImageSource,
    selection: &Selection,
    name: Option<&ImageReference>,
) -> Result<Imported, Failure> {
    raise_open_file_limit();
    let signals = DeferredSignals::block()?;
    let is_wanted = || signals.are_absent();
    let imported = store.import(source, selection, name, &is_wanted);
    imported.map_err(|error| match (source, &error) {
        // These errors are about the content, and do not contain the path.
        (ImageSource::Path(path), StoreError::Image(_) | StoreError::Refused(_)) => {
            failure(&error).about(&path.to_string_lossy())
        }
        _ => failure(&error),
    })
}

impl From<StoredImage> for ListedImage {
    fn from(image: StoredImage) -> Self {
        Self {
            names: image.names,
            digest: image.digest,
            disk: image.disk,
            size: image.size,
            storage: image.storage,
            imported: image.imported,
        }
    }
}

/// Writes a table with one line for each name, and for each image without a name.
fn write_table(output: &mut dyn Write, images: &[StoredImage]) -> io::Result<()> {
    let mut rows = vec![["NAME", "DIGEST", "SIZE", "IMPORTED"].map(str::to_owned)];
    for image in images {
        let digest: String = image.digest.digits().chars().take(SHORT_DIGEST).collect();
        let size = image.storage.as_u64().div_ceil(1 << 20);
        // Seconds are precise enough for people.
        let time = image.imported.split_once('.');
        let time = time.map_or(image.imported.clone(), |(time, _)| format!("{time}Z"));
        let mut names: Vec<_> = image.names.iter().map(ImageReference::familiar).collect();
        if names.is_empty() {
            names.push("-".to_owned());
        }
        rows.extend(names.into_iter().map(|name| {
            [
                name,
                digest.clone(),
                format!("{size}MiB"),
                escape_line(&time),
            ]
        }));
    }
    write_rows(output, &rows)
}

/// Returns the image store that the environment of this process selects.
pub(crate) fn store_of_user() -> Result<ImageStore, Failure> {
    ImageStore::of_user().map_err(|error| failure(&error))
}

impl From<StoreError> for Failure {
    fn from(error: StoreError) -> Self {
        failure(&error)
    }
}

/// Returns the failure for an error.
pub(crate) fn failure(error: &StoreError) -> Failure {
    Failure {
        code: error.code(),
        // The text can be from an image.
        detail: escape(&error.to_string()),
        fix: error.fix().map(str::to_owned),
    }
}

#[cfg(test)]
mod tests;
