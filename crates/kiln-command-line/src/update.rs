//! `kiln update`: changes a running VM.

use clap::{ArgGroup, Args};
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
#[command(group = ArgGroup::new("changes").required(true).multiple(true))]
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
    /// Name of the VM, a unique prefix of it, its URL, or the path of its API socket.
    #[arg(value_name = "VM")]
    name: String,
    /// New egress rules of a network that Kiln created, such as `reach=internet`. The field `id`
    /// selects the network card, `net0` by default. Can be repeated.
    #[arg(long = "net", value_name = "FIELDS", group = "changes")]
    networks: Vec<Fields>,
    /// Set any field that can change in a running VM, such as `balloon.size=1GiB` or
    /// `disks.disk0.size=20GiB`. A valid JSON value is parsed as JSON, any other is a string.
    #[arg(long = "set", value_name = "FIELD=VALUE", group = "changes")]
    settings: Vec<Field>,
}

impl Update {
    /// Changes the VM.
    pub(crate) fn run(&self) -> Result<(), Error> {
        let update = self.document()?;
        NamedVm::find(&self.name)?.update(&update)?;
        Ok(())
    }

    /// Returns the document for the flags.
    fn document(&self) -> Result<UpdateVm, Failure> {
        let mut document = Value::Object(Map::new());
        for fields in &self.networks {
            let table = fields.to_table("tap");
            let id = match table.get("id") {
                None => FIRST_NETWORK,
                Some(Value::String(id)) => id,
                Some(other) => return Err(no_text(other)),
            };
            // Another flag may have changed other fields of the same card.
            let card = child(child(&mut document, "networks"), id);
            fields.put_into(card, "tap");
            split_lists(card, NETWORK_LISTS);
            if let Some(card) = card.as_object_mut() {
                card.remove("id");
            }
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

/// Returns the failure for the ID of a network card that is JSON, but no text.
fn no_text(id: &Value) -> Failure {
    Failure {
        code: ErrorCode::InvalidValue,
        detail: format!("the `id` of a network card is a text, and not `{id}`"),
        fix: Some(format!("put it in quotes: `--net 'id=\"{id}\"'`")),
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
    fn several_flags_can_change_the_same_network_card() {
        let flags = [
            "--net=reach=dns",
            "--net=id=net0,send_rate_limit.bandwidth=50MiB",
            "--net=send_rate_limit.operations=9",
        ];
        let limit = serde_json::json!({ "bandwidth": "50MiB", "operations": 9 });
        let card = serde_json::json!({ "reach": ["dns"], "send_rate_limit": limit });
        let expected = serde_json::json!({ "networks": { "net0": card } });
        assert_eq!(document(&flags).unwrap(), expected);
    }

    #[test]
    fn the_id_of_a_network_card_is_never_ignored() {
        for id in ["1", "true", "{}"] {
            let failure = document(&[&format!("--net=id={id},reach=[]")]).unwrap_err();
            assert_eq!(failure.code, ErrorCode::InvalidValue, "{id}");
        }
        let expected = serde_json::json!({ "networks": { "1": { "reach": [] } } });
        assert_eq!(document(&["--net=id=\"1\",reach=[]"]).unwrap(), expected);
    }

    #[test]
    fn a_field_that_cannot_change_is_refused() {
        for flag in ["--net=tap1", "--set=cpu.max=2", "--net=reach=example"] {
            let failure = document(&[flag]).unwrap_err();
            assert_eq!(failure.code, ErrorCode::InvalidValue, "{flag}");
        }
        let error = Program::try_parse_from(["update", "web"]).unwrap_err();
        let error = error.to_string();
        assert!(
            error.contains("--net") && error.contains("--set"),
            "{error}"
        );
    }
}
