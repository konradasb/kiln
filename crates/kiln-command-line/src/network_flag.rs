//! Parsing of `--net`, whose fields include lists.

#[cfg(target_os = "linux")]
use serde_json::Value;

#[cfg(target_os = "linux")]
use crate::field_flags::Fields;
#[cfg(target_os = "linux")]
use crate::field_flags::split_lists;

/// The fields with a list as their value.
pub(crate) const NETWORK_LISTS: &[&str] = &["ports", "reach"];

/// The fields that not every backend supports, each with the backend that a new network card
/// requires for them. The first field of a flag in this order decides.
#[cfg(target_os = "linux")]
const BACKENDS: [(&str, &str); 3] = [
    ("ports", "user"),
    ("socket", "user"),
    ("reach", "automatic"),
];

/// Returns the network card for a flag.
///
/// Only a `user` network publishes ports or has a socket, and Kiln restricts the guest only on
/// networks other than a tap device. A flag with one of these fields therefore needs no `backend`.
#[cfg(target_os = "linux")]
pub(crate) fn network_table(fields: &Fields) -> Value {
    let mut table = fields.to_table("tap");
    split_lists(&mut table, NETWORK_LISTS);
    if let Some(table) = table.as_object_mut() {
        let backend = BACKENDS
            .iter()
            .find(|(field, _)| table.contains_key(*field));
        if let Some((_, backend)) = backend
            && !table.contains_key("tap")
        {
            table.entry("backend").or_insert_with(|| (*backend).into());
        }
    }
    table
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn ports_and_egress_rules_are_lists() {
        let table = |text: &str| network_table(&text.parse().unwrap());
        assert_eq!(table("tap0"), json!({ "tap": "tap0" }));
        assert_eq!(
            table("reach=internet"),
            json!({ "backend": "automatic", "reach": ["internet"] })
        );
        assert_eq!(
            table("id=lan,backend=automatic,reach=dns+tcp:10.0.0.5:5432"),
            json!({ "id": "lan", "backend": "automatic", "reach": ["dns", "tcp:10.0.0.5:5432"] })
        );
        assert_eq!(
            table("tap=tap0,reach=everything"),
            json!({ "tap": "tap0", "reach": ["everything"] })
        );
        assert_eq!(
            table("reach=dns,ports=8080:80+udp:5353:53"),
            json!({ "backend": "user", "reach": ["dns"], "ports": ["8080:80", "udp:5353:53"] })
        );
        assert_eq!(
            table("socket=/run/passt.sock,reach=internet"),
            json!({ "backend": "user", "socket": "/run/passt.sock", "reach": ["internet"] })
        );
        let nothing = json!({ "backend": "automatic", "reach": [] });
        assert_eq!(table("reach=[]"), nothing);
    }
}
