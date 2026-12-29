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
work="$(mktemp -d -t pepperskills-parts.XXXXXX)"
trap 'rm -rf "$work"' EXIT
run_part() {
  local dir="$work/$1"
  mkdir -p "$dir/home" "$dir/tmp" || return
  git clone --quiet . "$dir/repo" || return
  HOME="$dir/home" TMPDIR="$dir/tmp" bash "$dir/repo/scripts/check.sh" --part "$1"
}
pids=()
for part in "$@"; do
  { run_part "$part" 2>&1 | while IFS= read -r line || [[ -n "$line" ]]; do printf '[%s] %s\n' "$part" "$line"; done; } &
  pids+=("$!")
done
failed=
started=("$@")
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
for part in "$@"; do
  [[ -d "$work/$part/repo/dist" ]] || continue
  if [[ -z "$built" ]]; then
    built="$work/$part/repo/dist"
  elif ! diff -r "$built" "$work/$part/repo/dist"; then
    echo "part $part built different archives" >&2
    exit 1
  fi
done
if [[ -n "$built" ]]; then mkdir -p dist && cp -R "$built/." dist/; fi
