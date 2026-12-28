//! Builds the integration tests of the Go, Python and TypeScript SDKs, which use a real Kiln.
//!
//! The tests of each SDK become a single file, like a Rust test binary, so a lab host does not
//! require the repository. `lab/test-scripts/run-tests.sh` selects the interpreter by the file name
//! suffix.

use std::error::Error;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::process::Command;

use crate::architecture::Architecture;
use crate::node_package;
use crate::pinned_download::{ArchiveFormat, Asset, Contents};
use crate::process;

/// The file name of the Go tests.
const GO_PROGRAM: &str = "go-sdk.test";

/// The file name of the Python tests.
const PYTHON_PROGRAM: &str = "python-sdk.pyz";

/// The directory for the modules of the Python tests, relative to the workspace root.
const PYTHON_PARTS: &str = ".lab/python-tests";

/// The file name of the TypeScript tests.
const TYPESCRIPT_PROGRAM: &str = "typescript-sdk.mjs";

/// The Node.js release that runs the tests of the TypeScript package. It has the oldest major
/// version that the package supports.
const NODE_VERSION: &str = "v22.24.0";

/// Builds the tests of all SDKs in `tests`, and installs the Node.js runtime in `programs`.
pub(crate) fn build(
    architecture: Architecture,
    tests: &Path,
    programs: &Path,
) -> Result<(), Box<dyn Error>> {
    compile_go(
        architecture,
        "sdk/go",
        "./internal/labtests",
        &tests.join(GO_PROGRAM),
    )?;
    pack_python(&[("sdk/python/labtests", "")], &tests.join(PYTHON_PROGRAM))?;
    bundle_typescript(
        "sdk/typescript/labtests/vms.ts",
        &tests.join(TYPESCRIPT_PROGRAM),
    )?;
    Ok(node(architecture).install(programs)?)
}

/// Compiles the tests of a Go package. `module` is the directory of its module, relative to the
/// workspace root, and `package` the path of the package in the module.
pub(crate) fn compile_go(
    architecture: Architecture,
    module: &str,
    package: &str,
    program: &Path,
) -> Result<(), Box<dyn Error>> {
    let mut command = Command::new("go");
    command
        .args(["-C", module, "test", "-c", "-o"])
        .arg(program)
        .arg(package)
        .current_dir(process::workspace_root())
        // Without cgo, the program is static.
        .env("CGO_ENABLED", "0")
        .env("GOOS", "linux")
        .env("GOARCH", architecture.go_name());
    Ok(process::run(&mut command)?)
}

/// Packs Python modules and the Python SDK as one program. Each part is a directory with modules,
/// relative to the workspace root, and the name of its package in the program. The modules without
/// a package include `__main__`. The host requires Python.
pub(crate) fn pack_python(parts: &[(&str, &str)], program: &Path) -> Result<(), Box<dyn Error>> {
    let root = process::workspace_root();
    let packed = root.join(PYTHON_PARTS);
    if packed.exists() {
        fs::remove_dir_all(&packed)?;
    }
    for (directory, package) in parts.iter().chain([&("sdk/python/src/kiln", "kiln")]) {
        copy_modules(&root.join(directory), &packed.join(package))?;
    }
    let mut command = Command::new("python3");
    command
        .args(["-m", "zipapp", "--python", "/usr/bin/env python3"])
        .arg("--output")
        .arg(program)
        .arg(packed);
    Ok(process::run(&mut command)?)
}

/// Bundles a TypeScript program with the TypeScript SDK. `source` is relative to the workspace
/// root.
pub(crate) fn bundle_typescript(source: &str, program: &Path) -> Result<(), Box<dyn Error>> {
    node_package::install_tools()?;
    let root = process::workspace_root();
    let tools = root.join(node_package::PACKAGE_DIRECTORY);
    let mut command = Command::new(tools.join("node_modules/.bin/esbuild"));
    command
        .args(["--bundle", "--platform=node", "--target=node22"])
        .args(["--format=esm", "--log-level=warning"])
        .arg(format!("--outfile={}", program.display()))
        .arg(root.join(source));
    Ok(process::run(&mut command)?)
}

/// Returns the archive with Node.js.
fn node(architecture: Architecture) -> Asset {
    let (name, sha256) = match architecture {
        Architecture::X86_64 => (
            "x64",
            "041b90ba23e6cdf953295aa9eb437e4eba1e161eb492d52b63c1860ae428a463",
        ),
        Architecture::Aarch64 => (
            "arm64",
            "c43161714546e5d65752727747aa2cec49248b03429bc26d406a8c1b097cee85",
        ),
    };
    let release = format!("node-{NODE_VERSION}-linux-{name}");
    Asset {
        url: format!("https://nodejs.org/dist/{NODE_VERSION}/{release}.tar.gz"),
        sha256,
        contents: Contents::Archive(
            ArchiveFormat::TarGzip,
            vec![(format!("{release}/bin/node"), "node")],
        ),
    }
}

/// Copies the Python modules of a directory to a new directory.
fn copy_modules(from: &Path, to: &Path) -> Result<(), Box<dyn Error>> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let path = entry?.path();
        if path.extension() == Some(OsStr::new("py")) {
            fs::copy(&path, to.join(path.file_name().unwrap_or_default()))?;
        }
    }
    Ok(())
}
