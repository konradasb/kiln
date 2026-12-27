//! Path fields in a document.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use crate::SpecError;
use crate::error::Step;

/// A path with the location of its field.
pub(crate) type PathField<'document> = (Vec<Step>, &'document mut PathBuf);

/// Prepends the name of the enclosing field to the locations of paths.
pub(crate) fn within<'document>(
    name: impl Into<Cow<'static, str>>,
    fields: impl Iterator<Item = PathField<'document>>,
) -> impl Iterator<Item = PathField<'document>> {
    let name = name.into();
    fields.map(move |(mut steps, path)| {
        steps.insert(0, Step::Field(name.clone()));
        (steps, path)
    })
}

/// Returns the paths of the optional fields that are set.
pub(crate) fn optional<'document>(
    fields: impl IntoIterator<Item = (&'static str, &'document mut Option<PathBuf>)>,
) -> impl Iterator<Item = PathField<'document>> {
    let fields = fields.into_iter();
    fields.filter_map(|(name, path)| {
        let path = path.as_mut()?;
        Some((vec![Step::Field(name.into())], path))
    })
}

/// Returns the paths in a list.
pub(crate) fn list<'document>(
    name: &'static str,
    paths: &'document mut [PathBuf],
) -> impl Iterator<Item = PathField<'document>> {
    let paths = paths.iter_mut().enumerate();
    paths.map(move |(position, path)| {
        let way = vec![Step::Field(name.into()), Step::Entry(position)];
        (way, path)
    })
}

/// Resolves relative paths against a directory.
pub(crate) fn resolve<'document>(
    fields: impl IntoIterator<Item = PathField<'document>>,
    directory: &Path,
) {
    for (_, path) in fields {
        // `join` does not change an absolute path.
        *path = directory.join(&*path);
    }
}

/// Checks that all paths are absolute.
pub(crate) fn require_absolute<'document>(
    fields: impl IntoIterator<Item = PathField<'document>>,
) -> Result<(), SpecError> {
    for (steps, path) in fields {
        if path.is_relative() {
            let error = SpecError::invalid("the path must be absolute");
            return Err(steps.into_iter().rev().fold(error, SpecError::within));
        }
    }
    Ok(())
}
