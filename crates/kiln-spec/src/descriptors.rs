//! File descriptors in place of paths.
//!
//! `/dev/fd/5` in a path field, or in the `tap` of a network card, refers to file descriptor 5.
//! Kiln uses the open file, and does not resolve the path. The client passes the descriptors
//! together with the spec.
//!
//! The numbers are valid only for this request. A restore cannot open such a file again, so it must
//! replace each descriptor in the saved spec. See decision 0093.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::error::Step;
use crate::paths::{PathField, require_absolute};
use crate::{SpecError, SpecOverrides, VmSpec};

/// The directory whose entries refer to file descriptors.
const DIRECTORY: &str = "/dev/fd/";

/// Returns the number of the file descriptor to which a path or a tap device name refers, if any.
///
/// ```
/// use kiln_spec::descriptor_in;
///
/// assert_eq!(descriptor_in("/dev/fd/5"), Some(5));
/// assert_eq!(descriptor_in("/dev/fd/05"), None);
/// assert_eq!(descriptor_in("tap0"), None);
/// ```
#[must_use]
pub fn descriptor_in(path: impl AsRef<Path>) -> Option<u32> {
    let digits = path.as_ref().to_str()?.strip_prefix(DIRECTORY)?;
    let number: u32 = digits.parse().ok()?;
    // Only the canonical number is valid, so that equal paths always refer to equal files.
    (number.to_string() == digits).then_some(number)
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
            numbers.extend(descriptor_in(path));
        }
        let taps = self.networks.iter().filter_map(|card| card.tap.as_ref());
        numbers.extend(taps.filter_map(descriptor_in));
        Ok(numbers)
    }

    /// Clears all fields that refer to a file descriptor. [`Self::require_replacements`] detects
    /// fields that have not been set again.
    pub(crate) fn clear_descriptors(&mut self) {
        for (_, path) in self.paths_mut() {
            if descriptor_in(&*path).is_some() {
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
        let paths = self.paths_mut().into_iter();
        let mut cleared_paths = paths.filter(|(_, path)| path.as_os_str().is_empty());
        let cleared = cleared_paths.next().map(|(steps, _)| steps);
        let Some(steps) = cleared.or(cleared_tap) else {
            return Ok(());
        };
        let error =
            SpecError::invalid("the saved VM used a file descriptor here, which must be replaced");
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
fn named<'fields>(
    paths: Vec<PathField<'_>>,
    taps: impl Iterator<Item = Option<&'fields String>>,
) -> BTreeSet<u32> {
    let paths = paths
        .into_iter()
        .filter_map(|(_, path)| descriptor_in(path));
    paths
        .chain(taps.flatten().filter_map(descriptor_in))
        .collect()
}
