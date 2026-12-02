#!/usr/bin/env bash
# Apply local mihomo patches. A tree that already contains a patch is left unchanged.
set -euo pipefail

src=${1:?mihomo source}
here=$(cd "$(dirname "$0")" && pwd)
shopt -s nullglob
for patch in "$here"/*.patch; do
  if git -C "$src" apply --check "$patch" >/dev/null 2>&1; then
    git -C "$src" apply "$patch"
  elif git -C "$src" apply --check --reverse "$patch" >/dev/null 2>&1; then
    continue
  else
    echo "cannot apply $(basename "$patch") onto $src" >&2
    exit 1
  fi
done
