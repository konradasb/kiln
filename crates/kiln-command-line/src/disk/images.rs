//! `kiln disk convert` and `kiln disk inspect`: operations on images that are not raw.

use std::io::Write;
use std::path::PathBuf;

use clap::Args;
use clap::builder::{PossibleValuesParser, TypedValueParser};
use kiln_units::ByteSize;
use kiln_vmm::{ImageFileError, ImageFormat, convert_image, inspect_image};
use serde::Serialize;

use crate::Error;
use crate::deferred_signals::DeferredSignals;
use crate::failure::Failure;
use crate::output_format::write_document;

/// The arguments of `kiln disk convert`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln disk convert debian.qcow2 debian.img --from qcow2
  kiln disk convert web.qcow2 web.img --from qcow2 --referenced-file debian.qcow2

The raw image has the content that a VM would see, and does not depend on other files. It is sparse:
zeros need no storage. A guest can write to it without an overlay.

Kiln never opens a file only because an image refers to it, for example as its backing file. Specify
each of these files with `--referenced-file`, if the guest may read it. `kiln disk inspect` prints
the names in an image.

If Ctrl-C interrupts the conversion, no new file remains.")]
pub(super) struct Convert {
    /// Image to convert. The command does not change it.
    image: PathBuf,
    /// File for the raw image. It must not exist.
    output: PathBuf,
    /// Format of the image.
    #[arg(long, value_name = "FORMAT", value_parser = format_parser())]
    from: ImageFormat,
    /// File that the image refers to, such as a backing file. Can be repeated.
    #[arg(long = "referenced-file", value_name = "FILE")]
    referenced_files: Vec<PathBuf>,
}

/// The arguments of `kiln disk inspect`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln disk inspect debian.qcow2
  kiln disk inspect --format qcow2 upload.img

The command prints the properties in the header of the image as JSON, and does not check the rest.
`referenced_files` contains the names of other files in the image, such as its backing file. These
files can refer to further files.

Without `--format`, the first bytes of the file determine the format. The guest that wrote the image
can choose them, so do not use this result to select the format of an image that you do not trust.")]
pub(super) struct Inspect {
    /// Image to inspect.
    image: PathBuf,
    /// Format of the image.
    #[arg(long, value_name = "FORMAT", value_parser = format_parser())]
    format: Option<ImageFormat>,
}

/// The output of `kiln disk inspect`.
#[derive(Debug, Serialize)]
struct Properties {
    /// The name of the format.
    format: &'static str,
    /// The size of the disk.
    size: ByteSize,
    /// The size of a cluster or block, unless the image contains the whole disk in order.
    #[serde(skip_serializing_if = "Option::is_none")]
    cluster_size: Option<ByteSize>,
    /// The names of other files in the image.
    referenced_files: Vec<String>,
}

impl Convert {
    /// Converts the image.
    pub(super) fn run(&self) -> Result<(), Error> {
        let signals = DeferredSignals::block()?;
        let is_wanted = || signals.are_absent();
        let referenced = &self.referenced_files;
        let converted = convert_image(&self.image, self.from, referenced, &self.output, is_wanted);
        Ok(converted.map_err(|error| failure(&error))?)
    }
}

impl Inspect {
    /// Prints the properties.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let inspected = inspect_image(&self.image, self.format);
        let (format, outline) = inspected.map_err(|error| failure(&error))?;
        let properties = Properties {
            format: format.name(),
            size: outline.size,
            cluster_size: outline.cluster_size,
            referenced_files: outline.references,
        };
        Ok(write_document(output, &properties)?)
    }
}

/// Returns the parser for the name of a format.
fn format_parser() -> impl TypedValueParser<Value = ImageFormat> {
    let names = ImageFormat::ALL.map(ImageFormat::name);
    PossibleValuesParser::new(names).try_map(|name| {
        let mut formats = ImageFormat::ALL.into_iter();
        let format = formats.find(|format| format.name() == name);
        format.ok_or("the format is unknown")
    })
}

/// Returns the failure for an error.
fn failure(error: &ImageFileError) -> Failure {
    Failure {
        code: error.code(),
        detail: error.to_string(),
        fix: None,
    }
}
