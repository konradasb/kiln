//! Path fields in a document.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use crate::SpecError;
use crate::error::Step;

/// The problem of an empty path.
const EMPTY: &str = "the path is empty";

/// A path with the location of its field.
pub(crate) type PathField<'document> = (Vec<Step>, &'document mut PathBuf);

/// The content of a field, with the location of the field.
pub(crate) trait Located {
    /// Returns the location, from the outermost to the innermost step.
    fn steps_mut(&mut self) -> &mut Vec<Step>;
}

impl Located for PathField<'_> {
    fn steps_mut(&mut self) -> &mut Vec<Step> {
        &mut self.0
    }
}

/// Prepends the name of the enclosing field to the locations of fields.
pub(crate) fn within<F: Located>(
    name: impl Into<Cow<'static, str>>,
    fields: impl Iterator<Item = F>,
) -> impl Iterator<Item = F> {
    let name = name.into();
    fields.map(move |mut field| {
        field.steps_mut().insert(0, Step::Field(name.clone()));
        field
    })
}

/// Prepends the position of the enclosing list entry to the locations of fields.
pub(crate) fn within_entry<F: Located>(
    position: usize,
    fields: impl Iterator<Item = F>,
) -> impl Iterator<Item = F> {
    fields.map(move |mut field| {
        field.steps_mut().insert(0, Step::Entry(position));
        field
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

/// Resolves relative paths against a directory. An empty path stays empty, because it is not the
/// directory itself: a shell variable of the user has no value. Both checks refuse it.
pub(crate) fn resolve<'document>(
    fields: impl IntoIterator<Item = PathField<'document>>,
    directory: &Path,
) {
    for (_, path) in fields {
        if !path.as_os_str().is_empty() {
            // `join` does not change an absolute path.
            *path = directory.join(&*path);
        }
    }
}

/// Checks that no path is empty.
pub(crate) fn require_content<'document>(
    fields: impl IntoIterator<Item = PathField<'document>>,
) -> Result<(), SpecError> {
    for (steps, path) in fields {
        if path.as_os_str().is_empty() {
            let error = SpecError::invalid(EMPTY);
            return Err(steps.into_iter().rev().fold(error, SpecError::within));
        }
    }
    Ok(())
}

/// Checks that all paths are absolute.
pub(crate) fn require_absolute<'document>(
    fields: impl IntoIterator<Item = PathField<'document>>,
) -> Result<(), SpecError> {
    for (steps, path) in fields {
        if path.is_relative() {
            let error = SpecError::invalid(if path.as_os_str().is_empty() {
                EMPTY
            } else {
                "the path must be absolute"
            });
            return Err(steps.into_iter().rev().fold(error, SpecError::within));
        }
    }
    Ok(())
}
