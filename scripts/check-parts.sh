#!/usr/bin/env bash
# Run parts of scripts/check.sh at the same time on one machine, mainly for CI: check-parts.sh PART...
# Each part gets its own clone of HEAD, home and temporary directory, so parts share no state.
# Passes only when every part passed and all of them built the same archives, then copies these to dist.
set -euo pipefail
cd "$(dirname "$0")/.."
[[ $# -gt 0 ]] || { echo 'usage: check-parts.sh PART...' >&2; exit 2; }
if [[ -n "$(git status --porcelain)" ]]; then
  echo 'check-parts.sh tests a clone of HEAD: commit the changes first' >&2
  exit 2
fi
refuse_foreign_dist() { # Archives of another run would pass for the ones tested here.
  if [[ -n "$(ls -A dist 2>/dev/null)" ]]; then
    echo 'check-parts.sh: dist already holds files that this run did not build; move them away first' >&2
    exit 2
  fi
}
refuse_foreign_dist
# Short names: the tests bind Unix sockets below TMPDIR, and macOS limits their paths to 104 bytes.
temporary="${TMPDIR:-/tmp}"
work="$(mktemp -d "${temporary%/}/ck.XXXXXX")"
trap 'rm -rf "$work"' EXIT
started=("$@")
run_part() { # run_part INDEX NAME
  local dir="$work/$1"
  mkdir -p "$dir/home" "$dir/tmp" || return
  git clone --quiet . "$dir/repo" || return
  HOME="$dir/home" TMPDIR="$dir/tmp" bash "$dir/repo/scripts/check.sh" --part "$2"
}
pids=()
for index in "${!started[@]}"; do
  part="${started[$index]}"
  { run_part "$index" "$part" 2>&1 | while IFS= read -r line || [[ -n "$line" ]]; do printf '[%s] %s\n' "$part" "$line"; done; } &
  pids+=("$!")
done
failed=
for index in "${!pids[@]}"; do
  if wait "${pids[$index]}"; then
    echo "part ${started[$index]}: passed"
  else
    echo "part ${started[$index]}: FAILED" >&2
    failed=1
  fi
done
[[ -z "$failed" ]] || exit 1
built=
for index in "${!started[@]}"; do
  dist="$work/$index/repo/dist"
  [[ -d "$dist" ]] || continue
  if [[ -z "$built" ]]; then
    built="$dist"
  elif ! diff -r "$built" "$dist"; then
    echo "part ${started[$index]} built different archives" >&2
    exit 1
  fi
done
if [[ -n "$built" ]]; then
  refuse_foreign_dist
  mkdir -p dist
  cp -R "$built/." dist/
fi
