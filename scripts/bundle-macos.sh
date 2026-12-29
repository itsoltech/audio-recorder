#!/usr/bin/env bash
# Builds target/<profile>/Audio Recorder.app. For distribution, set
# MACOS_SIGNING_IDENTITY, SPARKLE_PUBLIC_KEY and RELEASE_REPO.
set -euo pipefail

PROFILE="${1:-release}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

unset AR_SPARKLE_DIR
if [[ -n "${SPARKLE_PUBLIC_KEY:-}" ]]; then
  [[ "$SPARKLE_PUBLIC_KEY" =~ ^[A-Za-z0-9+/]{43}=$ ]] || { echo "Invalid Sparkle public key" >&2; exit 1; }
  [[ "${RELEASE_REPO:-}" =~ ^[A-Za-z0-9-]+/[A-Za-z0-9_.-]+$ ]] || { echo "Expected RELEASE_REPO=owner/repo" >&2; exit 1; }
  AR_SPARKLE_DIR="$(scripts/fetch-sparkle.sh)"
  export AR_SPARKLE_DIR
fi

if [[ "$PROFILE" == "release" ]]; then
  cargo build --locked --release -p audio-recorder
  OUT="target/release"
else
  cargo build --locked -p audio-recorder
  OUT="target/debug"
fi

VERSION="$(cargo metadata --no-deps --format-version 1 \
  | python3 -c 'import sys,json; print([p for p in json.load(sys.stdin)["packages"] if p["name"]=="audio-recorder"][0]["version"])')"
# Tests pass a fresh directory so they never replace an installed local build.
APP="${2:-$OUT}/Audio Recorder.app"
if [[ -z "${2:-}" ]]; then
  rm -rf "$APP"
else
  mkdir "$APP"
fi
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Resources"
cp "$OUT/audio-recorder" "$APP/Contents/MacOS/Audio Recorder"
# Separate process and code identity for the GPUI window hosting native
# NSViews. It starts in editor-only mode and gets no capture entitlement.
cp "$OUT/audio-recorder" "$APP/Contents/MacOS/ar-take-editor"
cp "$OUT/ar-vst3-host" "$APP/Contents/MacOS/ar-vst3-host"
sed "s/__VERSION__/$VERSION/g" crates/app/resources/Info.plist > "$APP/Contents/Info.plist"

resources="$(cd "$APP/Contents/Resources" && pwd)"
plist="$APP/Contents/Info.plist"
xcode_major="$(xcodebuild -version 2>/dev/null | awk -F '[ .]' '/^Xcode / {print $2}' || true)"
if [[ "${GITHUB_ACTIONS:-}" == true ]] || (( ${xcode_major:-0} < 26 )); then
  scripts/prepare-icon.sh "$resources"
else
  scripts/compile-icon.sh "$resources"
fi
plutil -insert CFBundleIconName -string AppIcon "$plist"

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
TIMESTAMP=--timestamp=none
if [[ "$IDENTITY" == "Developer ID Application: "* ]]; then
  TIMESTAMP=--timestamp
fi
sign() {
  # Ad-hoc test bundles have no Team ID for hardened library validation.
  if [[ "$IDENTITY" != - || -z "${AR_SPARKLE_DIR:-}" ]]; then
    set -- --options runtime "$@"
  fi
  codesign --force "$TIMESTAMP" --sign "$IDENTITY" "$@"
}

if [[ -n "${AR_SPARKLE_DIR:-}" ]]; then
  plutil -insert SUPublicEDKey -string "$SPARKLE_PUBLIC_KEY" "$APP/Contents/Info.plist"
  plutil -insert SUFeedURL -string "https://github.com/$RELEASE_REPO/releases/latest/download/appcast.xml" "$APP/Contents/Info.plist"
  cp "$AR_SPARKLE_DIR/LICENSE" "$APP/Contents/Resources/Licenses/Sparkle.txt"
  FRAMEWORK="$APP/Contents/Frameworks/Sparkle.framework"
  ditto "$AR_SPARKLE_DIR/Sparkle.framework" "$FRAMEWORK"
  CODE="$FRAMEWORK/Versions/B"
  rm -rf "$FRAMEWORK"/{Headers,PrivateHeaders,Modules} "$CODE"/{Headers,PrivateHeaders,Modules}
  # Sign from the inside out. The downloader has its own sandbox entitlement.
  sign "$CODE/XPCServices/Installer.xpc"
  sign --preserve-metadata=entitlements "$CODE/XPCServices/Downloader.xpc"
  sign "$CODE/Autoupdate"
  sign "$CODE/Updater.app"
  sign "$FRAMEWORK"
fi
sign --entitlements crates/app/resources/vst-host-entitlements.plist "$APP/Contents/MacOS/ar-vst3-host"
sign --identifier dev.audio-recorder.app.take-editor --entitlements crates/app/resources/vst-host-entitlements.plist "$APP/Contents/MacOS/ar-take-editor"
sign --entitlements crates/app/resources/entitlements.plist "$APP"
codesign --verify --deep --strict "$APP"
echo "$APP"
