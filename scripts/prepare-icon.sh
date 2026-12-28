#!/usr/bin/env bash
# Apple-hosted graphics services may be unavailable on virtual machines.
# Regenerate the bundle resources on a Mac after any Icon Composer changes.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"
source_dir=crates/app/resources/AppIcon.icon
compiled=crates/app/resources/CompiledIcon
minimum="$(plutil -extract LSMinimumSystemVersion raw crates/app/resources/Info.plist)"
manifest() {
  export LC_ALL=C
  echo "macOS $minimum"
  shasum -a 256 "$source_dir/icon.json" "$source_dir"/Assets/* \
    "$compiled/AppIcon.icns" "$compiled/Assets.car"
}

if [[ "$1" == --refresh ]]; then
  scripts/compile-icon.sh "$compiled"
  xcodebuild -version > "$compiled/Xcode.txt"
  manifest > "$compiled/SHA256SUMS"
else
  manifest | diff -u "$compiled/SHA256SUMS" - || {
    echo 'Stale icon resources. Run scripts/prepare-icon.sh --refresh on a Mac with Xcode 26+.' >&2
    exit 1
  }
  mkdir -p "$1"
  cp "$compiled/AppIcon.icns" "$compiled/Assets.car" "$1/"
fi
