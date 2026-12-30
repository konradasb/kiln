//! The effect of a layer on the layers below it.

use super::*;
use crate::TreeError;

#[test]
fn a_later_layer_replaces_a_file() {
    let lower = layer(&[
        file("a", "old"),
        special("b", b'1', "a"),
        file("c", "unchanged"),
    ]);
    let upper = layer(&[file("a", "new")]);
    let files = convert(&[lower, upper]).unwrap();
    assert_eq!(content(&files["a"]), b"new");
    // The other name still belongs to the old file.
    assert_eq!(content(&files["b"]), b"old");
    assert_eq!(files["b"].links, 1);
    assert_eq!(content(&files["c"]), b"unchanged");
}

#[test]
fn a_later_layer_links_to_a_file_below() {
    let lower = layer(&[file("a", "content")]);
    let upper = layer(&[special("b", b'1', "a"), file(".wh.a", "")]);
    let files = convert(&[lower, upper]).unwrap();
    assert_eq!(paths(&files), ["b"]);
    assert_eq!(content(&files["b"]), b"content");
}

#[test]
fn a_link_to_itself_changes_nothing() {
    let layer = layer(&[file("a", "content"), special("a", b'1', "a")]);
    let files = convert(&[layer]).unwrap();
    assert_eq!(
        (content(&files["a"]), files["a"].links),
        (b"content".to_vec(), 1)
    );
}

#[test]
fn a_link_replaces_a_file_of_its_own_layer() {
    let layer = layer(&[
        file("a", "1"),
        file("b", "2"),
        special("a", b'1', "b"),
        file("c", "3"),
        special("c", b'2', "b"),
        file("d/e", "4"),
        special("d", b'1', "d/e"),
    ]);
    let files = convert(&[layer]).unwrap();
    assert_eq!(paths(&files), ["a", "b", "c", "d"]);
    assert_eq!((content(&files["a"]), files["a"].links), (b"2".to_vec(), 2));
    assert_eq!(files["c"].kind, FoundKind::SymbolicLink(b"b".to_vec()));
    assert_eq!((content(&files["d"]), files["d"].links), (b"4".to_vec(), 1));
}

#[test]
fn directories_are_merged() {
    let lower = layer(&[directory("d"), file("d/a", "1"), file("d/b", "1")]);
    let restricted = Header {
        path: b"d/",
        kind: b'5',
        permissions: 0o700,
        ..Header::default()
    };
    let upper = layer(&[(restricted, b""), file("d/b", "2")]);
    let files = convert(&[lower, upper]).unwrap();
    assert_eq!(paths(&files), ["d/a", "d/b"]);
    assert_eq!(content(&files["d/b"]), b"2");
    assert_eq!(files["d"].permissions, 0o700);
}

#[test]
fn a_file_and_a_directory_replace_each_other() {
    let lower = layer(&[file("a/b/c", "1"), file("d", "1"), special("e", b'2', "a")]);
    let upper = layer(&[file("a", "2"), file("d/f", "2"), directory("e")]);
    // The file `d` is not a directory, so the second layer is invalid.
    assert!(matches!(
        file_error(&[lower.clone(), upper]),
        FileError::Tree(TreeError::NotADirectory)
    ));
    let upper = layer(&[
        file("a", "2"),
        directory("d"),
        file("d/f", "2"),
        directory("e"),
    ]);
    let files = convert(&[lower, upper]).unwrap();
    assert_eq!(paths(&files), ["a", "d/f"]);
    // The directory has replaced the symbolic link.
    assert_eq!(files["e"].kind, FoundKind::Directory);
}

#[test]
fn a_whiteout_removes_a_file_of_the_layers_below() {
    let lower = layer(&[
        file("d/a", ""),
        file("d/b/c", ""),
        file("d/keep", ""),
        file("x", ""),
    ]);
    let upper = layer(&[
        file("d/.wh.a", ""),
        file("d/.wh.b", ""),
        file("d/.wh.missing", ""),
        file("missing/.wh.a", ""),
        file("./.wh.x", ""),
    ]);
    let files = convert(&[lower, upper]).unwrap();
    assert_eq!(files.keys().collect::<Vec<_>>(), ["", "d", "d/keep"]);
}

#[test]
fn a_whiteout_does_not_affect_its_own_layer() {
    let lower = layer(&[
        file("d/a", "1"),
        file("d/b", "1"),
        file("e/a", "1"),
        file("e/b", "1"),
    ]);
    for upper in [
        [
            file("d/a", "2"),
            file(".wh.d", ""),
            file("e/a", "2"),
            file("e/.wh..wh..opq", ""),
        ],
        [
            file(".wh.d", ""),
            file("d/a", "2"),
            file("e/.wh..wh..opq", ""),
            file("e/a", "2"),
        ],
    ] {
        let files = convert(&[lower.clone(), layer(&upper)]).unwrap();
        assert_eq!(paths(&files), ["d/a", "e/a"]);
        assert_eq!(content(&files["d/a"]), b"2");
    }
}

#[test]
fn an_opaque_whiteout_removes_all_files_in_a_directory() {
    let lower = layer(&[file("d/a/b", ""), file("d/c", ""), directory("d/e")]);
    let upper = layer(&[file("d/.wh..wh..opq", ""), file("d/a/new", "")]);
    let files = convert(&[lower, upper]).unwrap();
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        ["", "d", "d/a", "d/a/new"]
    );
}

#[test]
fn an_empty_directory_of_the_same_layer_survives_a_whiteout() {
    let lower = layer(&[file("d/a", "")]);
    let upper = layer(&[directory("d"), file(".wh.d", "")]);
    let files = convert(&[lower, upper]).unwrap();
    assert_eq!(files.keys().collect::<Vec<_>>(), ["", "d"]);
}

#[test]
fn whiteouts_of_aufs_are_ignored() {
    let files = convert(&[layer(&[
        directory(".wh..wh.plnk"),
        file(".wh..wh.aufs", ""),
    ])]);
    assert_eq!(files.unwrap().len(), 1);
}

#[test]
fn a_whiteout_cannot_remove_a_parent() {
    for name in [".wh.", ".wh..", ".wh...", "d/.wh.."] {
        let layer = layer(&[directory("d"), file(name, "")]);
        let error = file_error(&[layer]);
        assert!(
            matches!(error, FileError::Tree(TreeError::Whiteout)),
            "{name}"
        );
    }
}

#[test]
fn symbolic_links_stay_inside_of_the_image() {
    let lower = layer(&[
        directory("usr/lib"),
        special("lib", b'2', "usr/lib"),
        special("up", b'2', "../../../usr/./lib"),
        special("absolute", b'2', "/usr/lib"),
        special("chain", b'2', "absolute/../lib"),
        special("dangling", b'2', "new/directory"),
    ]);
    let upper = layer(&[
        file("lib/1", ""),
        file("up/2", ""),
        file("absolute/3", ""),
        file("chain/4", ""),
        file("dangling/5", ""),
        file("../../../../etc/passwd", ""),
        file("lib/../6", ""),
    ]);
    let files = convert(&[lower, upper]).unwrap();
    let mut names = paths(&files);
    names.retain(|name| !matches!(files[*name].kind, FoundKind::SymbolicLink(_)));
    let expected = [
        "6",
        "etc/passwd",
        "new/directory/5",
        "usr/lib/1",
        "usr/lib/2",
        "usr/lib/3",
        "usr/lib/4",
    ];
    assert_eq!(names, expected);
}

#[test]
fn a_loop_of_symbolic_links_is_refused() {
    let layer = layer(&[
        special("a", b'2', "b"),
        special("b", b'2', "a"),
        file("a/file", ""),
    ]);
    let error = file_error(&[layer]);
    assert!(matches!(error, FileError::Tree(TreeError::LinksInPath)));
}

#[test]
fn the_space_of_removed_files_is_empty_and_used_again() {
    let content = "x".repeat(20 << 20);
    let lower = layer(&[file("a", &content)]);
    let upper = layer(&[file(".wh.a", ""), file("b", "small")]);
    let image = MemoryImage::new(&[lower, upper]);
    let disk = image.convert(MAX_SIZE).unwrap();
    let blocks = disk.content();
    assert!(!blocks.iter().any(|(_, block)| block.starts_with(b"xx")));

    // Twenty layers of 20 MiB fit on a disk of 128 MiB, because each replaces the previous one.
    let layers: Vec<_> = ('a'..='t')
        .map(|letter| layer(&[file("a", &letter.to_string().repeat(20 << 20))]))
        .collect();
    let contents = MemoryImage::new(&layers).convert_and_check(ByteSize::from_mib(128));
    let files = contents.unwrap().files;
    assert!(
        super::content(&files[&b"a"[..]])
            .iter()
            .all(|byte| *byte == b't')
    );
}

#[test]
fn the_same_image_gives_the_same_disk() {
    let lower = layer(&[file("d/a", "1"), file("b", "2"), special("c", b'1', "b")]);
    let upper = layer(&[file("d/.wh.a", ""), file("e", "3")]);
    let image = MemoryImage::new(&[lower, upper]);
    let disks = [0; 3].map(|_| image.convert(MAX_SIZE).unwrap().content());
    assert!(disks[0] == disks[1] && disks[1] == disks[2]);
}
