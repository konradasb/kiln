//! Builds the integration tests of the applications in `examples`, which use a real Kiln.
//!
//! As with the tests of the SDKs, each becomes a single file that `lab/test-scripts/run-tests.sh`
//! can run.

use std::error::Error;
use std::path::Path;

use crate::architecture::Architecture;
use crate::sdk_tests::{bundle_typescript, compile_go, pack_python};

/// Builds the tests of all examples in `tests`.
pub(crate) fn build(architecture: Architecture, tests: &Path) -> Result<(), Box<dyn Error>> {
    pack_python(
        &[
            ("examples/code-sandbox/labtests", ""),
            ("examples/code-sandbox/code_sandbox", "code_sandbox"),
        ],
        &tests.join("code-sandbox.pyz"),
    )?;
    compile_go(
        architecture,
        "examples/ci-runner",
        ".",
        &tests.join("ci-runner.test"),
    )?;
    bundle_typescript(
        "examples/function-service/labtests/service.ts",
        &tests.join("function-service.mjs"),
    )
}
