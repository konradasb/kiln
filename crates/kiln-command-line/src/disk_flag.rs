//! Parsing of `--disk`, whose fields include lists.

use serde_json::Value;

use crate::field_flags::{Fields, split_lists};

/// The fields with a list as their value.
pub(crate) const DISK_LISTS: &[&str] = &["layers", "referenced_files"];

/// Returns the disk for a flag.
pub(crate) fn disk_table(fields: &Fields) -> Value {
    let mut table = fields.to_table("path");
    split_lists(&mut table, DISK_LISTS);
    table
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn layers_and_referenced_files_are_lists() {
        let table = |text: &str| disk_table(&text.parse().unwrap());
        assert_eq!(table("a.img"), json!({ "path": "a.img" }));
        assert_eq!(
            table("path=a.qcow2,format=qcow2,overlay=o,referenced_files=b.qcow2+c.img"),
            json!({
                "path": "a.qcow2",
                "format": "qcow2",
                "overlay": "o",
                "referenced_files": ["b.qcow2", "c.img"],
            })
        );
        assert_eq!(
            table("path=a,overlay=o,layers=b"),
            json!({ "path": "a", "overlay": "o", "layers": ["b"] })
        );
    }
}
