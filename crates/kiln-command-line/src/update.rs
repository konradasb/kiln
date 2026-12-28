//! `kiln update`: changes a running VM.

use clap::Args;
use kiln_api::UpdateVm;
use kiln_error_codes::ErrorCode;
use kiln_spec::UnknownFields;
use serde_json::{Map, Value};

use crate::Error;
use crate::failure::Failure;
use crate::field_flags::{Field, Fields, child, put, split_lists};
use crate::named_vm::NamedVm;
use crate::network_flag::NETWORK_LISTS;

/// The default network card for the flag `--net`.
const FIRST_NETWORK: &str = "net0";

/// The arguments of `kiln update`.
#[derive(Debug, Args)]
#[command(after_help = "\
Examples:
  kiln update web --net reach=internet
  kiln update web --net 'reach=[]'                          # no egress
  kiln update web --net 'reach=github.com+*.npmjs.org'      # only these sites
  kiln update web --net id=net1,reach=dns+tcp:10.0.0.5:5432
  kiln update web --set 'metadata={\"name\":\"web\"}'         # replaces the document
  kiln update web --set disks.disk0.rate_limit.bandwidth=50MiB
  kiln update web --set 'disks.disk0.rate_limit={}'         # no limit
  kiln update web --set pmem.pmem0.rate_limit.operations=100
  kiln update web --set memory.size=4GiB
  kiln update web --set 'lifecycle.deadline={\"after_ms\":30000,\"action\":\"pause\"}'
  kiln update web --set 'lifecycle.deadline={}'             # no deadline")]
pub(crate) struct Update {
    /// Name of the VM, a unique prefix of it, HOST/VM, or the URL of a remote VM.
    #[arg(value_name = "VM")]
    name: String,
    /// New egress rules of a network that Kiln created, such as `reach=internet`. The field `id`
    /// selects the network card, `net0` by default. Can be repeated.
    #[arg(
        long = "net",
        value_name = "FIELDS",
        required_unless_present = "settings"
    )]
    networks: Vec<Fields>,
    /// Set any field that can change in a running VM, such as `balloon.size=1GiB` or
    /// `disks.disk0.size=20GiB`. A valid JSON value is parsed as JSON, any other is a string.
    #[arg(long = "set", value_name = "FIELD=VALUE")]
    settings: Vec<Field>,
}

impl Update {
    /// Changes the VM.
    pub(crate) fn run(&self) -> Result<(), Error> {
        let update = self.document()?;
        NamedVm::find(&self.name)?.client().update(&update)?;
        Ok(())
    }

    /// Returns the document for the flags.
    fn document(&self) -> Result<UpdateVm, Failure> {
        let mut document = Value::Object(Map::new());
        for fields in &self.networks {
            let mut table = fields.to_table("tap");
            split_lists(&mut table, NETWORK_LISTS);
            let id = table.as_object_mut().and_then(|table| table.remove("id"));
            let id = id.as_ref().and_then(Value::as_str);
            let networks = child(&mut document, "networks");
            put(networks, &[id.unwrap_or(FIRST_NETWORK)], table);
        }
        for Field { path, value } in &self.settings {
            put(&mut document, path, value.clone());
        }
        kiln_spec::read_value(document, UnknownFields::Refuse).map_err(|error| Failure {
            code: ErrorCode::InvalidValue,
            detail: format!("the change is not possible while the VM is running: {error}"),
            fix: Some("see the examples in `kiln update --help`".to_owned()),
        })
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    /// A program with only this command.
    #[derive(Debug, Parser)]
    struct Program {
        #[command(flatten)]
        update: Update,
    }

    fn document(flags: &[&str]) -> Result<Value, Failure> {
        let words = ["update", "web"].iter().chain(flags);
        let program = Program::try_parse_from(words).unwrap();
        let document = program.update.document()?;
        Ok(serde_json::to_value(document).unwrap())
    }

    #[test]
    fn flags_are_combined_into_one_document() {
        let flags = [
            "--net=reach=dns+10.0.0.0/8",
            "--net=id=net1,reach=[]",
            "--set=memory.size=4GiB",
            "--set=cpu.count=2",
            "--set=pmem.pmem0.rate_limit.operations=100",
            "--set=lifecycle.deadline={\"after_ms\":30000,\"action\":\"pause\"}",
        ];
        let expected = serde_json::json!({
            "cpu": { "count": 2 },
            "lifecycle": { "deadline": { "after_ms": 30000, "action": "pause" } },
            "memory": { "size": "4GiB" },
            "networks": {
                "net0": { "reach": ["dns", "10.0.0.0/8"] },
                "net1": { "reach": [] },
            },
            "pmem": { "pmem0": { "rate_limit": { "operations": 100 } } },
        });
        assert_eq!(document(&flags).unwrap(), expected);
    }

    #[test]
    fn a_field_that_cannot_change_is_refused() {
        for flag in ["--net=tap1", "--set=cpu.max=2", "--net=reach=example"] {
            let failure = document(&[flag]).unwrap_err();
            assert_eq!(failure.code, ErrorCode::InvalidValue, "{flag}");
        }
        assert!(Program::try_parse_from(["update", "web"]).is_err());
    }
}
