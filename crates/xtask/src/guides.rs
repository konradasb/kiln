//! Runs the commands of the quick start, the cookbook and the comparison with other VMMs, word for
//! word.

use std::error::Error;

use crate::environment::{Environment, Files, Job, Program};
use crate::release_files::{self, RELEASE_DIRECTORY};
use crate::{other_vmms, process};

/// The guides, relative to the workspace root, with their file names.
const GUIDES: [(&str, &str); 3] = [
    ("README.md", "README.md"),
    ("docs/cookbook.md", "cookbook.md"),
    ("docs/DX-COMPARISON.md", "DX-COMPARISON.md"),
];

/// Builds the files of a release, and runs the commands of each guide with them.
pub(crate) fn follow(environment: Environment) -> Result<(), Box<dyn Error>> {
    environment.check_tests()?;
    let architecture = environment.architecture()?;
    release_files::pack_for(architecture)?;
    let vmms = other_vmms::fetch(architecture)?;
    let root = process::workspace_root();
    let jobs = GUIDES.map(|(guide, name)| Job {
        files: vec![
            Files::Directory {
                from: root.join(RELEASE_DIRECTORY),
                to: "release",
            },
            Files::Directory {
                from: vmms.clone(),
                to: "vmms",
            },
            Files::Single {
                from: vec![root.join(guide)],
                to: "",
            },
        ],
        program: Program::PrivilegedScript("lab/test-scripts/follow-guide.sh"),
        arguments: vec![name.to_owned(), "release".to_owned()],
        variables: &[],
        results: &[],
    });
    environment.run(&jobs)
}
