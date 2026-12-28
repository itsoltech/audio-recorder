#!/usr/bin/env bash
# Compile the same Icon Composer project in CI and in the signed bundle.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
mkdir -p "$1"
resources="$(cd "$1" && pwd)"
plist="$ROOT/crates/app/resources/Info.plist"
partial="$(mktemp)"
trap 'rm -f "$partial"' EXIT
xcrun actool "$ROOT/crates/app/resources/AppIcon.icon" --compile "$resources" \
  --platform macosx --minimum-deployment-target "$(plutil -extract LSMinimumSystemVersion raw "$plist")" \
  --target-device mac --app-icon AppIcon --output-partial-info-plist "$partial" \
  --standalone-icon-behavior all --output-format human-readable-text --warnings --notices
[[ -s "$resources/Assets.car" ]]
[[ -s "$resources/AppIcon.icns" ]]
[[ "$(plutil -extract CFBundleIconName raw "$partial")" == AppIcon ]]
