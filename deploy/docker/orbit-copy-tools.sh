#!/bin/sh
# Copy catalog tools into a worker's tools volume (ADR 0018).
# Usage: orbit-copy-tools <destination> <slug>...
# Slugs arrive as arguments, never through a shell string. Each file is copied under a
# temporary name and renamed into place, so a worker already running a binary from a
# shared volume never sees a half-written file.
set -eu
dest="${1:?usage: orbit-copy-tools <destination> <slug>...}"
shift
[ -d "$dest" ] || { echo "orbit-copy-tools: $dest is not a directory" >&2; exit 1; }
for slug in "$@"; do
  case "$slug" in
    ''|*[!a-z0-9_-]*) echo "orbit-copy-tools: invalid tool '$slug'" >&2; exit 1 ;;
  esac
  src="/opt/orbit/tools/$slug"
  [ -d "$src" ] || { echo "orbit-copy-tools: unknown tool '$slug'" >&2; exit 1; }
  for file in "$src"/*; do
    name=$(basename "$file")
    if [ -x "$dest/$name" ] && cmp -s "$file" "$dest/$name"; then
      continue
    fi
    cp "$file" "$dest/.$name.$$"
    chmod 0755 "$dest/.$name.$$"
    mv -f "$dest/.$name.$$" "$dest/$name"
  done
  echo "orbit-copy-tools: $slug ready"
done
