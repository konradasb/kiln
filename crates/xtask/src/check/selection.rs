//! The selection of checks on the command line.

use std::collections::BTreeSet;

use super::CheckError;
use super::list::{CHECKS, Check};

/// Returns the checks with these names, or all checks if there are none. A name selects the check
/// that has exactly this name, or else all checks whose names contain it.
pub(super) fn select(names: &[String]) -> Result<Vec<&'static Check>, CheckError> {
    let mut selected = BTreeSet::new();
    for name in names {
        let found = matches(&name.to_lowercase());
        if found.is_empty() {
            return Err(CheckError::Unknown { name: name.clone() });
        }
        selected.extend(found);
    }
    let checks = CHECKS.iter();
    Ok(checks
        .filter(|check| names.is_empty() || selected.contains(check.name))
        .collect())
}

/// Returns the names of the checks that a name in lower case selects.
fn matches(wanted: &str) -> Vec<&'static str> {
    let mut names = all_names();
    if let Some(name) = names.iter().find(|name| name.to_lowercase() == wanted) {
        return vec![name];
    }
    names.retain(|name| name.to_lowercase().contains(wanted));
    names
}

/// Returns the names of all checks.
pub(super) fn all_names() -> Vec<&'static str> {
    CHECKS.iter().map(|check| check.name).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Returns the names of the checks that these arguments select.
    fn selected(names: &[&str]) -> Vec<&'static str> {
        let names: Vec<_> = names.iter().map(|&name| name.to_owned()).collect();
        let checks = select(&names).unwrap();
        checks.into_iter().map(|check| check.name).collect()
    }

    #[test]
    fn a_name_selects_one_check_or_all_that_contain_it() {
        assert_eq!(selected(&[]), all_names());
        assert_eq!(selected(&["tests"]), ["tests"]);
        assert_eq!(selected(&["Lints, AArch64"]), ["lints, aarch64"]);
        let python = ["Python format", "Python lints", "Python types"];
        assert!(selected(&["python"]).starts_with(&python));
        assert_eq!(selected(&["website", "format"]), ["format", "website"]);
    }

    #[test]
    fn an_unknown_name_lists_the_checks() {
        let error = select(&["tests".to_owned(), "tset".to_owned()]).err();
        let message = error.unwrap().to_string();
        assert!(message.starts_with("no check has `tset`"), "{message}");
        assert!(message.ends_with("\n  website"), "{message}");
    }
}
