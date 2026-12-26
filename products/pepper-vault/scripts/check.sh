#!/usr/bin/env bash
set -euo pipefail

case ${1:-} in
    storage|isolation|receiver) ;;
    *) echo 'usage: check.sh storage|isolation|receiver' >&2; exit 2 ;;
esac
if ! command -v cargo >/dev/null; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
if ! command -v cargo >/dev/null; then
    echo 'Cargo missing. Install Rust with rustfmt and clippy.' >&2
    exit 1
fi
cd "$(dirname "$0")/../prototypes/$1"
version=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
# Reuse an identical stable installation without downloading a second copy.
if [[ $(rustc +stable --version 2>/dev/null || true) == "rustc $version "* ]]; then
    export RUSTUP_TOOLCHAIN=stable
fi
[[ $(rustc --version) == "rustc $version "* ]] || {
    echo "Rust $version required" >&2
    exit 1
}
"${PYTHON:-python3}" ../../scripts/dependencies.py
cargo fmt --all -- --check
cargo clippy --locked --workspace --all-targets -- -D warnings
cargo test --locked --workspace | "${PYTHON:-python3}" ../../scripts/test_results.py
