#!/usr/bin/env bash
# Only the archive is cached. Verify it before extracting tools or code.
set -euo pipefail
version=2.11.1
sha256=d1ab0b72bb04127d1bc3c530a65521a69399149c772d18937e4b5a18a73ade98
cd "$(dirname "$0")/.."
dir="$PWD/target/sparkle-$version"
archive="Sparkle-$version.tar.xz"
mkdir -p "$dir"
cd "$dir"
if [[ ! -f "$archive" ]]; then
  curl -fsSL --retry 3 "https://github.com/sparkle-project/Sparkle/releases/download/$version/$archive" -o "$archive.tmp"
  mv "$archive.tmp" "$archive"
fi
echo "$sha256  $archive" | shasum -a 256 -c - >&2
tar -xf "$archive" Sparkle.framework bin LICENSE
echo "$dir"
