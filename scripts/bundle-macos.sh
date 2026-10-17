#!/usr/bin/env bash
# Builds target/<profile>/audio-recorder.app. Signs ad-hoc unless
# MACOS_SIGNING_IDENTITY is set (e.g. "Developer ID Application: …").
set -euo pipefail

PROFILE="${1:-release}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

if [[ "$PROFILE" == "release" ]]; then
  cargo build --release -p audio-recorder
  OUT="target/release"
else
  cargo build -p audio-recorder
  OUT="target/debug"
fi

VERSION="$(cargo metadata --no-deps --format-version 1 \
  | python3 -c 'import sys,json; print([p for p in json.load(sys.stdin)["packages"] if p["name"]=="audio-recorder"][0]["version"])')"
APP="$OUT/audio-recorder.app"
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$OUT/audio-recorder" "$APP/Contents/MacOS/audio-recorder"
sed "s/__VERSION__/$VERSION/g" crates/app/resources/Info.plist > "$APP/Contents/Info.plist"

# License texts travel with the app: its own and those of the fonts and
# icons it embeds, as listed in NOTICE.
mkdir -p "$APP/Contents/Resources/Licenses"
cp NOTICE LICENSE-MIT LICENSE-APACHE crates/app/assets/fonts/*.txt \
  crates/app/assets/icons/LICENSE-Lucide.txt "$APP/Contents/Resources/Licenses/"

# A stable signing identity keeps macOS privacy permissions (microphone,
# system audio recording) across rebuilds. Ad-hoc signatures change with
# every build, and macOS then silently denies audio capture.
IDENTITY="${MACOS_SIGNING_IDENTITY:-}"
if [[ -z "$IDENTITY" ]]; then
  IDENTITY="$(security find-identity -v -p codesigning \
    | sed -n 's/.*"\(Apple Development: [^"]*\)".*/\1/p' | head -1)"
fi
if [[ -z "$IDENTITY" ]]; then
  echo "warning: no Apple Development identity found, signing ad-hoc;" >&2
  echo "         audio permissions will reset after every rebuild" >&2
  IDENTITY="-"
fi
codesign --force --options runtime --timestamp=none \
  --entitlements crates/app/resources/entitlements.plist \
  --sign "$IDENTITY" "$APP"
codesign --verify --deep --strict "$APP"
echo "$APP"
