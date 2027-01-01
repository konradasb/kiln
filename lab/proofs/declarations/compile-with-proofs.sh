#!/bin/sh
# Runs the compiler for a crate of the workspace, including its proofs. Cargo calls this script as
# RUSTC_WORKSPACE_WRAPPER, with the compiler as the first argument. A setting for all crates would
# also compile the proofs of dependencies, which use more of Kani.
set -eu

# Only crates for the target of the check have this option, and neither build scripts nor macros.
case " $* " in
*" --target "*) exec "$@" --cfg kani --extern kani ;;
*) exec "$@" ;;
esac
