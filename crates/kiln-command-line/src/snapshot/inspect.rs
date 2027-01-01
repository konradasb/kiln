//! `kiln snapshot inspect`: the metadata of a snapshot.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use kiln_api::Snapshot;
use kiln_cpu_profile::CpuVendor;
use kiln_snapshot::{Description, ReadError, STATE_FILE, SnapshotStream, read_state};
use kiln_spec::{VmSpec, saved_spec};
use serde::{Deserialize, Serialize};

use super::cpu_requirements::{CpuRequirements, SavedVcpu, first_vcpu};
use super::stream_file::{about_stream, not_opened, open_stream};
use crate::Error;
use crate::failure::Failure;
use crate::output_format::{Format, write_document};
use crate::terminal_text::escape_line;

/// The arguments of `kiln snapshot inspect`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln snapshot inspect web.snapshot | jq .spec.disks
  kiln snapshot inspect web.snapshot --output table

`cpu` describes the processor that a host needs to restore the snapshot, with the names of `kiln cpu
profile`. `kiln cpu check` compares it with the processor of a host.")]
pub(super) struct Inspect {
    /// Directory of the snapshot, a file with a stream, or - for a stream on standard input.
    #[arg(value_name = "SNAPSHOT")]
    snapshot: PathBuf,
    /// Output format. The table does not contain the spec.
    #[arg(short, long, value_enum, default_value = "json")]
    output: Format,
}

/// The metadata of a snapshot and of its VM.
#[derive(Debug, Serialize)]
struct InspectedSnapshot {
    /// The metadata of the snapshot.
    #[serde(flatten)]
    snapshot: Snapshot,
    /// The requirements for the processor of a host, if the state describes them.
    #[serde(skip_serializing_if = "Option::is_none")]
    cpu: Option<CpuRequirements>,
    /// The spec of the VM.
    spec: VmSpec,
}

/// The parts of the machine state that this command reads. All other parts are skipped, because a
/// tree of the complete state could need many times the size of the file in memory.
#[derive(Debug, Deserialize)]
pub(super) struct InspectedState {
    /// The spec of the VM.
    #[serde(deserialize_with = "saved_spec")]
    spec: VmSpec,
    /// The processor of the first vCPU. All vCPUs have the same features.
    #[serde(default, rename = "vcpus", deserialize_with = "first_vcpu")]
    vcpu: Option<SavedVcpu>,
}

impl Inspect {
    /// Prints the metadata. This does not validate the machine state, so it also works for
    /// snapshots that this host cannot restore.
    pub(super) fn run(&self, output: &mut dyn Write) -> Result<(), Error> {
        let (description, state) = read(&self.snapshot)?;
        let inspected = InspectedSnapshot::new(&description, state);
        Ok(inspected.write(self.output, output)?)
    }
}

impl InspectedSnapshot {
    /// Selects the values for the user from the state of a snapshot.
    fn new(description: &Description, state: InspectedState) -> Self {
        let InspectedState { spec, vcpu } = state;
        let cpu = vcpu.and_then(|vcpu| CpuRequirements::of(&vcpu, &description.architecture));
        Self {
            snapshot: Snapshot::from(description),
            cpu,
            spec,
        }
    }

    /// Writes the values in a format.
    fn write(&self, format: Format, output: &mut dyn Write) -> io::Result<()> {
        match format {
            Format::Table => write_lines(output, self),
            Format::Json => write_document(output, self),
        }
    }
}

/// Writes a line for each known value, without the spec.
fn write_lines(output: &mut dyn Write, inspected: &InspectedSnapshot) -> io::Result<()> {
    let InspectedSnapshot {
        snapshot,
        cpu,
        spec,
    } = inspected;
    let list = |values: &[String]| (!values.is_empty()).then(|| values.join(" "));
    let mut lines = vec![
        ("id", Some(snapshot.id.clone())),
        ("parent", snapshot.parent.clone()),
        ("created", Some(snapshot.created.clone())),
        ("kiln version", Some(snapshot.kiln.clone())),
        ("architecture", Some(snapshot.architecture.clone())),
        // The size in `snapshot` is the length of a file, with unused ranges of addresses.
        ("memory size", Some(spec.memory.size.to_string())),
        (
            "maximum memory size",
            spec.memory.max.map(|max| max.to_string()),
        ),
        ("disks", list(&snapshot.disks)),
    ];
    if let Some(cpu) = cpu {
        let vendor = cpu.vendor.map(|vendor| match vendor {
            CpuVendor::Intel => "intel".to_owned(),
            CpuVendor::Amd => "amd".to_owned(),
        });
        lines.extend([
            ("cpu vendor", vendor),
            ("cpu model (midr)", cpu.midr.map(|midr| midr.to_string())),
            ("cpu address bits", Some(cpu.address_bits.to_string())),
            ("cpu features", list(&cpu.features)),
            // The descriptions contain spaces.
            (
                "cpu features without name",
                (!cpu.unnamed_features.is_empty()).then(|| cpu.unnamed_features.join(", ")),
            ),
            (
                "excluded vulnerabilities",
                list(&cpu.excluded_vulnerabilities),
            ),
        ]);
    }
    for (name, value) in lines {
        if let Some(value) = value {
            // A line feed in the value would look like the end of the line.
            let value = escape_line(&value);
            writeln!(output, "{name:25}  {value}")?;
        }
    }
    Ok(())
}

/// Reads the state from a snapshot directory or stream.
pub(super) fn read(snapshot: &Path) -> Result<(Description, InspectedState), Failure> {
    if !snapshot.is_dir() {
        let stream = SnapshotStream::open(open_stream(snapshot)?);
        let stream = stream.map_err(|error| about_stream(error, snapshot))?;
        return read_state(stream.state()).map_err(|error| not_read(snapshot, &error));
    }
    let path = snapshot.join(STATE_FILE);
    let file = File::open(&path).map_err(|error| not_opened(&path, &error))?;
    read_state(file).map_err(|error| not_read(&path, &error))
}

/// Returns the failure for an invalid state.
fn not_read(path: &Path, error: &ReadError) -> Failure {
    let detail = format!("cannot read {}: {error}", path.display());
    Failure::of(error.code(), &detail, None)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use kiln_snapshot::Checksum;
    use kiln_test_files::TestDirectory;
    use kiln_units::ByteSize;
    use serde_json::{Value, json};

    use super::*;

    /// The state of a snapshot of Kiln 1.0.
    const RELEASED: &[u8] = include_bytes!("../../../kiln-vmm/tests/snapshots/1.0/full/state");

    /// The snapshot can come from anybody.
    #[test]
    fn an_invalid_state_cannot_control_the_terminal() {
        let files = TestDirectory::new("inspected-version");
        let state = files.join(STATE_FILE);
        let text = "\u{1b}[2J\n  fix: run this";
        let (header, rest) = str::from_utf8(RELEASED).unwrap().split_once('\n').unwrap();
        for changes in [
            json!({ "kiln_snapshot": u32::MAX, "kiln": text }),
            json!({ "kiln_snapshot": text }),
        ] {
            let mut header: Value = serde_json::from_str(header).unwrap();
            for (field, value) in changes.as_object().unwrap() {
                header[field] = value.clone();
            }
            let mut header = header.to_string();
            header.pop();
            let checksum = Checksum::of(header.as_bytes());
            let header = format!(r#"{header},"description_crc32":"{checksum}"}}"#);
            fs::write(&state, format!("{header}\n{rest}")).unwrap();
            let failure = read(&files).unwrap_err();
            assert!(!failure.detail.contains(char::is_control), "{failure}");
            assert!(failure.detail.contains("fix: run this"), "{failure}");
        }
    }

    /// Returns the output for this snapshot.
    fn inspect(format: Format) -> String {
        let (description, state) = read_state(RELEASED).unwrap();
        let mut printed = Vec::new();
        let inspected = InspectedSnapshot::new(&description, state);
        inspected.write(format, &mut printed).unwrap();
        String::from_utf8(printed).unwrap()
    }

    #[test]
    fn both_formats_contain_the_required_features() {
        let document: Value = serde_json::from_str(&inspect(Format::Json)).unwrap();
        assert_eq!(document["architecture"], "x86_64");
        assert!(document["spec"]["cpu"].is_object());
        let features = document["cpu"]["features"].as_array().unwrap();
        let features: Vec<_> = features.iter().filter_map(Value::as_str).collect();
        assert!(features.contains(&"sha_ni"), "{features:?}");

        let table = inspect(Format::Table);
        let line = table.lines().find(|line| line.starts_with("cpu features "));
        let (_, listed) = line.unwrap().split_at(27);
        assert_eq!(listed, features.join(" "));
        assert!(
            table.contains("\ncpu vendor                 intel\n"),
            "{table}"
        );
    }

    #[test]
    fn the_table_contains_the_memory_sizes_of_the_spec() {
        let (mut description, mut state): (_, InspectedState) = read_state(RELEASED).unwrap();
        // The range for the additional memory has 2 GiB.
        description.memory_bytes = 2304 << 20;
        state.spec.memory.size = ByteSize::from_mib(256);
        state.spec.memory.max = Some(ByteSize::from_gib(1));
        let inspected = InspectedSnapshot::new(&description, state);
        let mut table = Vec::new();
        inspected.write(Format::Table, &mut table).unwrap();
        let table = String::from_utf8(table).unwrap();
        let sizes = "memory size                256MiB\nmaximum memory size        1GiB\n";
        assert!(table.contains(sizes), "{table}");
    }

    #[test]
    fn the_states_of_all_releases_can_be_inspected() {
        const RELEASES: [&[u8]; 6] = [
            include_bytes!("../../../kiln-vmm/tests/snapshots/0.2/full/state"),
            include_bytes!("../../../kiln-vmm/tests/snapshots/0.2/incremental/state"),
            include_bytes!("../../../kiln-vmm/tests/snapshots/0.3/full/state"),
            include_bytes!("../../../kiln-vmm/tests/snapshots/0.3/incremental/state"),
            RELEASED,
            include_bytes!("../../../kiln-vmm/tests/snapshots/1.0/incremental/state"),
        ];
        for file in RELEASES {
            let (_, original) = read_state::<Value>(file).unwrap();
            let (_, state) = read_state::<InspectedState>(file).unwrap();
            assert!(state.vcpu.is_some());
            // The output can have additional fields with their default values.
            let spec = serde_json::to_value(&state.spec).unwrap();
            for (name, saved) in original["spec"]["cpu"].as_object().unwrap() {
                assert_eq!(&spec["cpu"][name], saved);
            }
            assert_eq!(spec["name"], original["spec"]["name"]);
            assert_eq!(
                spec["disks"][0]["path"],
                original["spec"]["disks"][0]["path"]
            );
        }
    }

    #[test]
    fn the_size_of_the_state_in_memory_is_limited() {
        let entries = vec!["{}"; 300].join(",");
        let state = format!(r#"{{ "spec": {{ "networks": [{entries}] }} }}"#);
        let error = serde_json::from_str::<InspectedState>(&state).unwrap_err();
        assert!(error.to_string().contains("`networks`"), "{error}");
        let state = format!(r#"{{ "spec": {{ {} }} }}"#, " ".repeat(16 << 20));
        let error = serde_json::from_str::<InspectedState>(&state).unwrap_err();
        assert!(error.to_string().contains("`spec` is 16MiB"), "{error}");
        // The other parts are not read.
        let state = r#"{ "spec": {}, "vcpus": [{ "state": {} }, 1, [2]], "board": [{}] }"#;
        let state: InspectedState = serde_json::from_str(state).unwrap();
        assert!(state.vcpu.is_some());
    }

    #[test]
    fn control_characters_of_the_snapshot_are_escaped() {
        let (description, _): (_, InspectedState) = read_state(RELEASED).unwrap();
        let mut snapshot = Snapshot::from(&description);
        snapshot.kiln = "\u{1b}[31m1\n2".to_owned();
        let inspected = InspectedSnapshot {
            snapshot,
            cpu: None,
            spec: VmSpec::default(),
        };
        let mut printed = Vec::new();
        write_lines(&mut printed, &inspected).unwrap();
        let printed = String::from_utf8(printed).unwrap();
        let expected = "kiln version               \\u001b[31m1\\n2\n";
        assert!(printed.contains(expected), "{printed}");
    }
}
