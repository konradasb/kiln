//! A comparison of random layers with a simple model of their effect.

use std::collections::{BTreeMap, BTreeSet};

use proptest::collection::vec;
use proptest::prelude::*;

use super::*;

/// A file in a layer.
#[derive(Clone, Debug)]
enum Change {
    /// A directory.
    Directory(String),
    /// A file, which gets a unique content.
    File(String),
    /// Another name for the file with the second path.
    Link(String, String),
    /// The removal of a file of the layers below.
    Remove(String),
    /// The removal of all files of the layers below in a directory.
    Clear(String),
}

impl Change {
    /// Returns whether the change removes files.
    fn is_removal(&self) -> bool {
        matches!(self, Self::Remove(_) | Self::Clear(_))
    }
}

/// A file in the model: nothing for a directory, or the content.
type Model = BTreeMap<String, Option<String>>;

/// The change is not possible.
#[derive(Debug)]
struct Impossible;

/// Returns the path of the directory with a file.
fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(parent, _)| parent)
}

/// Removes a path and everything below it.
fn remove(model: &mut Model, path: &str) {
    let below = format!("{path}/");
    model.retain(|other, _| other != path && !other.starts_with(&below));
}

/// Creates the missing directories of a path.
fn create_parents(model: &mut Model, path: &str) -> Result<(), Impossible> {
    for (position, _) in path.match_indices('/') {
        let directory = model.entry(path[..position].to_owned()).or_default();
        if directory.is_some() {
            return Err(Impossible);
        }
    }
    Ok(())
}

/// Checks that no parent of a path is a file.
fn check_parents(model: &Model, path: &str) -> Result<(), Impossible> {
    let mut parents = path.match_indices('/').map(|(end, _)| &path[..end]);
    let is_file = parents.any(|parent| model.get(parent).is_some_and(Option::is_some));
    if is_file { Err(Impossible) } else { Ok(()) }
}

/// Applies a change to the model.
fn apply(model: &mut Model, change: &Change, new_content: String) -> Result<(), Impossible> {
    match change {
        Change::Remove(path) => {
            check_parents(model, path)?;
            remove(model, path);
        }
        Change::Clear(path) => {
            let below = format!("{path}/");
            check_parents(model, &below)?;
            model.retain(|other, _| !other.starts_with(&below));
        }
        Change::Directory(path) => {
            create_parents(model, path)?;
            if model.get(path).is_some_and(Option::is_some) {
                remove(model, path);
            }
            model.insert(path.clone(), None);
        }
        Change::File(path) => {
            create_parents(model, path)?;
            remove(model, path);
            model.insert(path.clone(), Some(new_content));
        }
        Change::Link(path, target) => {
            create_parents(model, path)?;
            let content = model.get(target).cloned().flatten().ok_or(Impossible)?;
            if model.get(path).cloned().flatten().as_ref() != Some(&content) {
                remove(model, path);
                model.insert(path.clone(), Some(content));
            }
        }
    }
    Ok(())
}

/// Applies a layer to the model, and returns the changes that are possible. The removals come first,
/// because they only affect the layers below.
fn apply_layer(model: &mut Model, mut changes: Vec<Change>, layer: usize) -> Vec<Change> {
    changes.sort_by_key(|change| !change.is_removal());
    let mut possible = Vec::new();
    for change in changes {
        let mut attempt = model.clone();
        let content = format!("{layer}-{}", possible.len());
        if apply(&mut attempt, &change, content).is_ok() {
            *model = attempt;
            possible.push(change);
        }
    }
    possible
}

/// Returns the archive of a layer.
fn archive(changes: &[Change], layer: usize, order: &[usize]) -> Vec<u8> {
    let mut writer = ArchiveWriter::default();
    for number in order {
        let content = format!("{layer}-{number}");
        let (path, kind, target, content) = match &changes[*number] {
            Change::Directory(path) => (path.clone(), b'5', "", ""),
            Change::File(path) => (path.clone(), b'0', "", content.as_str()),
            Change::Link(path, target) => (path.clone(), b'1', target.as_str(), ""),
            Change::Remove(path) => {
                let name = path.rsplit('/').next().unwrap();
                (format!("{}/.wh.{name}", parent(path)), b'0', "", "")
            }
            Change::Clear(path) => (format!("{path}/.wh..wh..opq"), b'0', "", ""),
        };
        let header = Header {
            path: path.as_bytes(),
            kind,
            target: target.as_bytes(),
            ..Header::default()
        };
        writer.add(&header, content.as_bytes());
    }
    writer.finish()
}

/// Checks that a disk has the files of the model.
fn compare(files: &BTreeMap<String, FoundFile>, model: &Model) {
    let mut inodes = BTreeMap::<_, BTreeSet<_>>::new();
    let mut found = Model::new();
    for (path, file) in files.iter().filter(|(path, _)| !path.is_empty()) {
        let content = match &file.kind {
            FoundKind::Directory => None,
            _ => Some(String::from_utf8(content(file)).unwrap()),
        };
        if let Some(content) = &content {
            inodes
                .entry(content.clone())
                .or_default()
                .insert(file.inode);
        }
        found.insert(path.clone(), content);
    }
    assert_eq!(&found, model);
    // Each content occurs in only one file, which can have several names.
    assert!(inodes.values().all(|inodes| inodes.len() == 1));
}

/// Returns a strategy for paths with few different names, so that they often meet.
fn path() -> impl Strategy<Value = String> {
    vec("[ab]", 1..4).prop_map(|names| names.join("/"))
}

/// Returns a strategy for changes.
fn change() -> impl Strategy<Value = Change> {
    prop_oneof![
        2 => path().prop_map(Change::Directory),
        4 => path().prop_map(Change::File),
        2 => (path(), path()).prop_map(|(path, target)| Change::Link(path, target)),
        2 => path().prop_map(Change::Remove),
        1 => path().prop_map(Change::Clear),
    ]
}

/// Returns the archives of layers, and the model of their result. The removals of each layer come
/// first or last.
fn convert_layers(layers: &[Vec<Change>], removals_first: bool) -> Vec<Vec<u8>> {
    let layers = layers.iter().enumerate().map(|(layer, changes)| {
        let mut order: Vec<_> = (0..changes.len()).collect();
        order.sort_by_key(|number| changes[*number].is_removal() != removals_first);
        archive(changes, layer, &order)
    });
    layers.collect()
}

proptest! {
    #[test]
    fn the_layers_have_the_effect_of_the_model(layers in vec(vec(change(), 0..10), 1..5)) {
        let mut model = Model::new();
        let layers: Vec<_> = layers
            .into_iter()
            .enumerate()
            .map(|(layer, changes)| apply_layer(&mut model, changes, layer))
            .collect();
        compare(&convert(&convert_layers(&layers, true)).unwrap(), &model);
        // A removal after a file in its place can make the layer invalid, but never changes the
        // result.
        if let Ok(files) = convert(&convert_layers(&layers, false)) {
            compare(&files, &model);
        }
    }
}
