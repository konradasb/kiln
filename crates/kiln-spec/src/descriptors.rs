//! File descriptors in place of paths.
//!
//! `/dev/fd/5` in a path field, or in the `tap` of a network card, refers to file descriptor 5.
//! Kiln uses the open file, and does not resolve the path. The client passes the descriptors
//! together with the spec.
//!
//! A disk layer can also be a file in an open directory: `/dev/fd/5/base.layer`. A restore uses
//! such paths for the disks of a snapshot whose directory was passed.
//!
//! The numbers are valid only for this request. A restore cannot open such a file again, so it must
//! replace each descriptor in the saved spec. See decisions 0093 and 0231.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::error::Step;
use crate::paths::{PathField, require_absolute};
use crate::{SpecError, SpecOverrides, VmSpec};

/// The directory whose entries refer to file descriptors.
const DIRECTORY: &str = "/dev/fd/";

/// A path that refers to a file descriptor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PassedPath<'path> {
    /// The number of the file descriptor.
    pub descriptor: u32,
    /// The relative path of a file in the directory with this descriptor. Only the layers of a disk
    /// can be such files.
    pub file: Option<&'path Path>,
}

impl<'path> PassedPath<'path> {
    /// Returns the file descriptor that a path refers to, or `None` for an ordinary path.
    ///
    /// ```
    /// use std::path::Path;
    ///
    /// use kiln_spec::PassedPath;
    ///
    /// let layer = PassedPath::parse("/dev/fd/5/base.layer").unwrap();
    /// assert_eq!((layer.descriptor, layer.file), (5, Some(Path::new("base.layer"))));
    /// assert_eq!(PassedPath::parse("/dev/fd/5").unwrap().file, None);
    /// assert_eq!(PassedPath::parse("/dev/fd/05/base.layer"), None);
    /// ```
    #[must_use]
    pub fn parse<P: AsRef<Path> + ?Sized>(path: &'path P) -> Option<Self> {
        let rest = path.as_ref().to_str()?.strip_prefix(DIRECTORY)?;
        let (digits, file) = match rest.split_once('/') {
            Some((digits, file)) => (digits, Some(Path::new(file))),
            None => (rest, None),
        };
        let descriptor: u32 = digits.parse().ok()?;
        // Only the canonical number is valid, so that equal paths always refer to equal files.
        (descriptor.to_string() == digits).then_some(Self { descriptor, file })
    }

    /// Returns the number of the file descriptor that a path refers to, if any. The path can be
    /// that of a file in a passed directory.
    #[must_use]
    pub fn descriptor_of(path: impl AsRef<Path>) -> Option<u32> {
        PassedPath::parse(&path).map(|passed| passed.descriptor)
    }
}

/// Returns the number of the file descriptor to which a path or a tap device name refers, if any.
/// Returns `None` for a file in a passed directory.
///
/// ```
/// use kiln_spec::descriptor_in;
///
/// assert_eq!(descriptor_in("/dev/fd/5"), Some(5));
/// assert_eq!(descriptor_in("/dev/fd/05"), None);
/// assert_eq!(descriptor_in("/dev/fd/5/base.layer"), None);
/// assert_eq!(descriptor_in("tap0"), None);
/// ```
#[must_use]
pub fn descriptor_in(path: impl AsRef<Path>) -> Option<u32> {
    let passed = PassedPath::parse(&path)?;
    passed.file.is_none().then_some(passed.descriptor)
}

impl VmSpec {
    /// Returns the numbers of all file descriptors in the spec.
    #[must_use]
    pub fn descriptors(&self) -> BTreeSet<u32> {
        let taps = self.networks.iter().map(|card| card.tap.as_ref());
        named(self.clone().paths_mut(), taps)
    }

    /// Checks that all paths are absolute, and returns the numbers of all file descriptors in the
    /// spec. The spec does not change: with the mutable reference, this function needs no copy, in
    /// contrast to [`Self::descriptors`].
    ///
    /// # Errors
    ///
    /// Fails for the first relative path.
    pub fn absolute_descriptors(&mut self) -> Result<BTreeSet<u32>, SpecError> {
        let mut numbers = BTreeSet::new();
        for (steps, path) in self.paths_mut() {
            require_absolute([(steps, &mut *path)])?;
            numbers.extend(PassedPath::descriptor_of(path));
        }
        let taps = self.networks.iter().filter_map(|card| card.tap.as_ref());
        numbers.extend(taps.filter_map(descriptor_in));
        Ok(numbers)
    }

    /// Clears all fields that refer to a file descriptor. [`Self::require_replacements`] detects
    /// fields that have not been set again.
    pub(crate) fn clear_descriptors(&mut self) {
        for (_, path) in self.paths_mut() {
            if PassedPath::parse(&*path).is_some() {
                *path = PathBuf::new();
            }
        }
        for tap in self
            .networks
            .iter_mut()
            .filter_map(|card| card.tap.as_mut())
        {
            if descriptor_in(&*tap).is_some() {
                tap.clear();
            }
        }
    }

    /// Checks that all cleared fields have been set again.
    pub(crate) fn require_replacements(&mut self) -> Result<(), SpecError> {
        let taps = self.networks.iter().enumerate();
        let cleared_tap = taps
            .filter(|(_, card)| card.tap.as_deref() == Some(""))
            .map(|(position, _)| {
                vec![
                    Step::Field("networks".into()),
                    Step::Entry(position),
                    Step::Field("tap".into()),
                ]
            })
            .next();
        let cleared_path = self
            .paths_mut()
            .find(|(_, path)| path.as_os_str().is_empty());
        let cleared = cleared_path.map(|(steps, _)| steps);
        let Some(steps) = cleared.or(cleared_tap) else {
            return Ok(());
        };
        let device = match &*steps {
            [Step::Field(table), Step::Entry(position), ..] if table == "disks" => {
                let disk = self.disks.get(*position);
                disk.and_then(|disk| disk.id.as_deref())
            }
            _ => None,
        };
        let place = device.map(|id| format!(" of the disk `{id}`"));
        let error = SpecError::invalid(format!(
            "the saved VM used a file descriptor here, which must be replaced in the overrides{}",
            place.unwrap_or_default()
        ));
        Err(steps.into_iter().rev().fold(error, SpecError::within))
    }
}

impl SpecOverrides {
    /// Returns the numbers of all file descriptors in the overrides.
    #[must_use]
    pub fn descriptors(&self) -> BTreeSet<u32> {
        let taps = self.networks.values().map(|card| card.tap.as_ref());
        named(self.clone().paths_mut(), taps)
    }
}

/// Returns the file descriptors in a list of paths and tap device names.
fn named<'spec, 'fields>(
    paths: impl IntoIterator<Item = PathField<'spec>>,
    taps: impl Iterator<Item = Option<&'fields String>>,
) -> BTreeSet<u32> {
    let paths = paths
        .into_iter()
        .filter_map(|(_, path)| PassedPath::descriptor_of(path));
    paths
        .chain(taps.flatten().filter_map(descriptor_in))
        .collect()
}
