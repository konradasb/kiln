//! The resolution of paths in a layer.
//!
//! The directories of a path can be symbolic links, which are followed inside the tree. The last name
//! is not resolved: an entry replaces a symbolic link, and does not write to its target. Docker and
//! containerd do the same.

use super::{FileTree, LayerNumber, NodeContent, NodeId, TreeError, implicit_directory};
use crate::limits::{MAX_LINKS_IN_PATH, MAX_NAME_LENGTH, MAX_PATH_LENGTH};

/// The place of a file in the tree.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum Place {
    /// The root directory.
    Root,
    /// A name in a directory. The file does not have to exist.
    Name {
        /// The directory.
        directory: NodeId,
        /// The name.
        name: Box<[u8]>,
    },
}

/// The treatment of a directory in a path that does not exist.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Missing {
    /// The directory is created by this layer.
    Create(LayerNumber),
    /// The path has no place.
    Ignore,
}

impl FileTree {
    /// Returns the place for a file of a layer. Missing directories are created.
    ///
    /// # Errors
    ///
    /// Fails if the path is invalid, or if a part of it is not a directory.
    pub(crate) fn place(&mut self, path: &[u8], layer: LayerNumber) -> Result<Place, TreeError> {
        let place = self.resolve(path, Missing::Create(layer))?;
        // All missing directories exist now.
        place.ok_or(TreeError::NotADirectory)
    }

    /// Returns the place of a file, or nothing if its directory does not exist.
    ///
    /// # Errors
    ///
    /// Fails if the path is invalid, or if a part of it is not a directory.
    pub(crate) fn existing_place(&mut self, path: &[u8]) -> Result<Option<Place>, TreeError> {
        self.resolve(path, Missing::Ignore)
    }

    /// Resolves a path.
    fn resolve(&mut self, path: &[u8], missing: Missing) -> Result<Option<Place>, TreeError> {
        let mut names = clean(path)?;
        let Some(name) = names.pop() else {
            return Ok(Some(Place::Root));
        };
        // The names that are not resolved yet. The next one is the last.
        let mut pending: Vec<Box<[u8]>> = names.into_iter().rev().map(Box::from).collect();
        // The directories from the root to the current one.
        let mut directories = vec![Self::ROOT];
        let mut links = 0_usize;
        while let Some(next) = pending.pop() {
            if *next == *b".." {
                // The parent of the root directory is the root directory.
                if directories.len() > 1 {
                    directories.pop();
                }
                continue;
            }
            let current = directories.last().copied().unwrap_or(Self::ROOT);
            let child = match (self.child(current, &next), missing) {
                (Some(child), _) => child,
                (None, Missing::Ignore) => return Ok(None),
                (None, Missing::Create(layer)) => {
                    let child = self.create(implicit_directory())?;
                    let place = Place::Name {
                        directory: current,
                        name: next,
                    };
                    self.set_child(&place, child, layer)?;
                    child
                }
            };
            match &self.node(child).content {
                NodeContent::Directory(_) => directories.push(child),
                NodeContent::SymbolicLink(target) => {
                    links = links.saturating_add(1);
                    if links > MAX_LINKS_IN_PATH {
                        return Err(TreeError::LinksInPath);
                    }
                    if target.starts_with(b"/") {
                        directories.truncate(1);
                    }
                    let names = names_of(target)?;
                    // An empty name also needs time, so the length of the target counts.
                    let rest = self.free_link_bytes.checked_sub(target.len());
                    let rest = rest.ok_or(TreeError::FollowedLinks)?;
                    pending.extend(names.into_iter().rev().map(Box::from));
                    self.free_link_bytes = rest;
                }
                _ => return Err(TreeError::NotADirectory),
            }
        }
        Ok(Some(Place::Name {
            directory: directories.last().copied().unwrap_or(Self::ROOT),
            name: name.into(),
        }))
    }
}

/// Returns the names in a path, without the empty ones and `.`.
fn names_of(path: &[u8]) -> Result<Vec<&[u8]>, TreeError> {
    if path.len() > MAX_PATH_LENGTH {
        return Err(TreeError::PathLength);
    }
    let names = path.split(|byte| *byte == b'/');
    let names: Vec<_> = names.filter(|name| !matches!(name, [] | [b'.'])).collect();
    if names.iter().any(|name| name.len() > MAX_NAME_LENGTH) {
        return Err(TreeError::NameLength);
    }
    Ok(names)
}

/// Returns the names in the path of an entry. A name before `..` is removed without looking at the
/// file, as in the Go library.
fn clean(path: &[u8]) -> Result<Vec<&[u8]>, TreeError> {
    let mut cleaned = Vec::new();
    for name in names_of(path)? {
        if name == b".." {
            cleaned.pop();
        } else {
            cleaned.push(name);
        }
    }
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_tree::Node;

    #[test]
    fn the_total_length_of_followed_links_has_a_limit() {
        let mut tree = FileTree::new();
        let link = Node::new(
            0o777,
            NodeContent::SymbolicLink(b"directory".as_slice().into()),
        );
        let place = tree.place(b"link", 0).unwrap();
        tree.insert(&place, link, 0).unwrap();
        tree.free_link_bytes = 20;
        tree.place(b"link/1", 0).unwrap();
        tree.place(b"link/2", 0).unwrap();
        // Paths without a link need nothing.
        tree.place(b"directory/3", 0).unwrap();
        let error = tree.place(b"link/4", 0).unwrap_err();
        assert_eq!(error, TreeError::FollowedLinks);
    }
}
