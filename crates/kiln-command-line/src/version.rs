//! `kiln version`: the version, and the features that are available on this host.

use std::io::{self, Write};

use clap::{Args, ValueEnum};
use kiln_api::{SnapshotFormats, Version};
use kiln_snapshot::format;

/// The arguments of `kiln version`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln version
  kiln version --output json | jq -e '.features | index(\"network.automatic\")'

Programs should check for the features that they need, and not compare versions. An empty list of
features means that this host cannot run VMs. On Linux, `kiln doctor` prints the reason.")]
pub(crate) struct ShowVersion {
    /// Output format.
    #[arg(short, long, value_enum, default_value = "text")]
    output: Format,
}

/// The output formats.
#[derive(Clone, Copy, Debug, ValueEnum)]
enum Format {
    /// Plain text.
    Text,
    /// The JSON document of the API.
    Json,
}

impl ShowVersion {
    /// Prints the version.
    pub(crate) fn run(&self, output: &mut dyn Write) -> io::Result<()> {
        let version = of_this_process();
        match self.output {
            Format::Text => {
                let features = if version.features.is_empty() {
                    "none, because this host cannot run VMs".to_owned()
                } else {
                    version.features.join(", ")
                };
                writeln!(output, "kiln {}", version.version)?;
                writeln!(output, "API {}", version.api)?;
                writeln!(output, "snapshot format {}", version.snapshot_format.writes)?;
                writeln!(output, "features: {features}")
            }
            Format::Json => {
                serde_json::to_writer_pretty(&mut *output, &version)?;
                writeln!(output)
            }
        }
    }
}

/// Returns the version document with the available features. The checks open files, so this must be
/// called before the thread is confined.
pub(crate) fn of_this_process() -> Version {
    #[cfg(target_os = "linux")]
    let features = crate::host_features::of_this_process();
    // VMs require Linux.
    #[cfg(not(target_os = "linux"))]
    let features = Vec::new();
    let snapshot_format = SnapshotFormats {
        writes: format::NEWEST,
        reads: (format::OLDEST..=format::NEWEST).collect(),
    };
    Version::new(env!("CARGO_PKG_VERSION"), &features, snapshot_format)
}
