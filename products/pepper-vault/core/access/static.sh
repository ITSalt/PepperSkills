#!/usr/bin/env bash
# Build the command for a server: one static file for Linux x86_64, with its
# SHA-256 next to it. It runs on Linux x86_64 and needs the static library of
# glibc there (libc6-dev).
set -euo pipefail
output=$(cd "${1:?usage: static.sh DIRECTORY}" && pwd)
cd "$(dirname "$0")/.."
target=x86_64-unknown-linux-gnu name=pepper-vault-linux-x86_64
# The file goes to other computers, so it does not name the home directory here.
flags="-C target-feature=+crt-static -C strip=symbols --remap-path-prefix=$HOME=/build"
RUSTFLAGS=$flags cargo build --locked --release \
    --package pepper-vault-access --bin pepper-vault --no-default-features \
    --target "$target" --target-dir target/static
cp "target/static/$target/release/pepper-vault" "$output/$name"
cd "$output"
sha256sum "$name" > "$name.sha256"
