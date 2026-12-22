#!/usr/bin/env bash
# Format check, lints (warnings are errors), tests and documentation for the
# whole workspace. Needs Rust and a Python >= 3.10 (the Python module's
# build script looks for one).
set -euo pipefail
cd "$(dirname "$0")/.."

cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps
