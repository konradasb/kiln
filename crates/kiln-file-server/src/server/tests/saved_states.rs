//! Tests of saved states that are invalid, or that could give a guest more access.

use super::*;
use crate::saved::SavedHandle;

#[test]
fn an_invalid_state_is_refused() {
    let mut share = Share::new(Access::ReadWrite);
    let node = |id, name: &str| {
        let digits = name.bytes().map(|byte| format!("{byte:02x}"));
        let name = digits.collect::<Vec<_>>().concat();
        format!(r#"{{"id":{id},"parent":1,"name":"{name}","kind":32768,"lookups":1}}"#)
    };
    let state = |nodes: &str| {
        format!(r#"{{"next_node":5,"next_handle":0,"nodes":[{nodes}],"handles":[]}}"#)
    };
    let mut restore = |nodes: &str| share.server.restore(state(nodes).as_bytes());
    assert_eq!(restore(&node(2, "a")), Ok(()));
    for nodes in [
        node(2, ".."),
        node(2, "../../etc"),
        node(1, "a"),
        node(5, "a"),
        [node(2, "a"), node(2, "b")].join(","),
        "{}".to_owned(),
    ] {
        assert_eq!(restore(&nodes), Err(Errno::INVAL), "{nodes}");
    }
}

#[test]
fn a_state_cannot_open_a_file_of_a_read_only_directory_for_writes() {
    let state = |flags: OFlags| {
        let node = r#"{"id":2,"parent":1,"name":"61","kind":32768,"lookups":1}"#;
        let handle = format!(
            r#"{{"id":0,"node":2,"flags":{}}}"#,
            open_flags_for_guest(flags)
        );
        format!(r#"{{"next_node":3,"next_handle":1,"nodes":[{node}],"handles":[{handle}]}}"#)
    };
    let restore = |access, flags| {
        let mut share = Share::new(access);
        fs::write(share.path("a"), "content").unwrap();
        share.server.restore(state(flags).as_bytes())
    };
    assert_eq!(restore(Access::ReadOnly, OFlags::RDONLY), Ok(()));
    for flags in [OFlags::RDWR, OFlags::WRONLY] {
        assert_eq!(restore(Access::ReadOnly, flags), Err(Errno::INVAL));
        assert_eq!(restore(Access::ReadWrite, flags), Ok(()));
    }
}

#[test]
fn a_cycle_of_directories_is_an_error() {
    let mut share = Share::new(Access::ReadWrite);
    let node = |id: u64, parent: u64| {
        format!(r#"{{"id":{id},"parent":{parent},"name":"61","kind":16384,"lookups":1}}"#)
    };
    let nodes = [node(2, 3), node(3, 2)].join(",");
    let state = format!(r#"{{"next_node":5,"next_handle":0,"nodes":[{nodes}],"handles":[]}}"#);
    share.server.restore(state.as_bytes()).unwrap();
    assert_eq!(share.look_up(2, "x").unwrap_err(), Errno::LOOP);
}

#[test]
fn a_state_with_invalid_handles_is_refused() {
    let mut share = Share::new(Access::ReadWrite);
    let handle = |id| SavedHandle {
        id,
        node: fuse::ROOT,
        flags: 0,
    };
    let mut restore =
        |handles: &[SavedHandle]| share.server.handles.restore(handles, 2, Access::ReadWrite);
    assert_eq!(restore(&[handle(0), handle(1)]), Ok(()));
    // The next file would get the number of the second handle.
    assert_eq!(restore(&[handle(0), handle(2)]), Err(Errno::INVAL));
    assert_eq!(restore(&[handle(1), handle(1)]), Err(Errno::INVAL));
}
