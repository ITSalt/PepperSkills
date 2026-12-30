#!/usr/bin/env bash
set -euo pipefail

features= packages=--workspace tested=--workspace
case ${1:-} in
    storage|isolation|receiver) workspace=prototypes/$1 scripts=../../scripts ;;
    # Optional parts of the product must not escape the audit and the checks.
    core) workspace=core scripts=../scripts features=--all-features ;;
    launcher) workspace=launcher scripts=../scripts ;;
    desktop)
        workspace=desktop scripts=../scripts
        # The window needs the WebKit of the system on Linux. The audit covers
        # it all the same: it reads the whole lockfile. It has no tests of its
        # own on any system: the finished application is started instead.
        tested+=' --exclude pepper-vault-desktop'
        [[ $(uname) != Linux ]] || packages=$tested ;;
    *) echo 'usage: check.sh storage|isolation|receiver|core|desktop|launcher' >&2; exit 2 ;;
esac
if ! command -v cargo >/dev/null; then
    export PATH="$HOME/.cargo/bin:$PATH"
fi
if ! command -v cargo >/dev/null; then
    echo 'Cargo missing. Install Rust with rustfmt and clippy.' >&2
    exit 1
fi
cd "$(dirname "$0")/../$workspace"
version=$(sed -n 's/^channel = "\(.*\)"/\1/p' rust-toolchain.toml)
# Reuse an identical stable installation without downloading a second copy.
if [[ $(rustc +stable --version 2>/dev/null || true) == "rustc $version "* ]]; then
    export RUSTUP_TOOLCHAIN=stable
fi
[[ $(rustc --version) == "rustc $version "* ]] || {
    echo "Rust $version required" >&2
    exit 1
}
"${PYTHON:-python3}" "$scripts"/dependencies.py ${features:+"$features"}
cargo fmt --all -- --check
# shellcheck disable=SC2086
cargo clippy --locked $packages ${features:+"$features"} --all-targets -- -D warnings
# shellcheck disable=SC2086
cargo test --locked $tested ${features:+"$features"} | "${PYTHON:-python3}" "$scripts"/test_results.py
