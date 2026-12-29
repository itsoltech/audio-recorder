#!/usr/bin/env bash
# Offline after fetching the pinned SDK and Cargo dependencies. Never use
# the developer's keychain or publish the test build.
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export RELEASE_REPO=example/recorder-test
export MACOS_SIGNING_IDENTITY=-
sparkle="$(scripts/fetch-sparkle.sh)"

# Exercise the same relaunch delegate Sparkle calls after the download.
clang -fobjc-arc -Icrates/app/src -F"$sparkle" -framework Sparkle -framework AppKit \
  -Wl,-rpath,"$sparkle" -x objective-c -o "$work/check" - <<'OBJC'
#import "updates.m"
#include <assert.h>
int main(void) {
    @autoreleasepool {
        ARUpdateDelegate *delegate = [ARUpdateDelegate new];
        SPUStandardUpdaterController *controller = [[SPUStandardUpdaterController alloc]
            initWithStartingUpdater:NO updaterDelegate:delegate userDriverDelegate:nil];
        SPUUpdater *updater = controller.updater;
        assert(ARBeginSession() && ARBeginSession());
        AREndSession();
        assert(![delegate updaterShouldRelaunchApplication:updater]);
        AREndSession();
        assert([delegate updaterShouldRelaunchApplication:updater]);
        assert(!ARBeginSession());
        [delegate updater:updater didAbortWithError:[NSError errorWithDomain:@"test" code:1 userInfo:nil]];
        assert(ARBeginSession());
        AREndSession();
    }
}
OBJC
"$work/check"

swift - "$work" <<'SWIFT'
import Foundation
import CryptoKit
let key = Curve25519.Signing.PrivateKey()
let dir = URL(fileURLWithPath: CommandLine.arguments[1])
try key.rawRepresentation.base64EncodedData().write(to: dir.appendingPathComponent("private"))
try key.publicKey.rawRepresentation.base64EncodedData().write(to: dir.appendingPathComponent("public"))
SWIFT
SPARKLE_PUBLIC_KEY="$(cat "$work/public")" scripts/bundle-macos.sh debug "$work"
app="$work/Audio Recorder.app"
plist="$app/Contents/Info.plist"
version="$(plutil -extract CFBundleVersion raw "$plist")"
for key in CFBundleName CFBundleDisplayName CFBundleExecutable; do
  [[ "$(plutil -extract "$key" raw "$plist")" == "Audio Recorder" ]]
done
[[ "$(plutil -extract CFBundleIdentifier raw "$plist")" == dev.audio-recorder.app ]]
[[ "$(plutil -extract SUEnableAutomaticChecks raw "$plist")" == false ]]
[[ "$(plutil -extract SURequireSignedFeed raw "$plist")" == true ]]
[[ -s "$app/Contents/Resources/$(plutil -extract CFBundleIconFile raw "$plist")" ]]
[[ "$(plutil -extract CFBundleIconName raw "$plist")" == AppIcon ]]
[[ -s "$app/Contents/Resources/Assets.car" ]]
host="$app/Contents/MacOS/ar-vst3-host"
[[ -x "$host" && "$(lipo -archs "$host")" == arm64 ]]
if otool -L "$host" | grep -q 'Sparkle.framework/'; then
  echo "The VST3 host must be independent of Sparkle" >&2
  exit 1
fi
entitlement="com.apple.security.cs.disable-library-validation"
codesign -d --entitlements - "$host" 2>/dev/null | grep -q "$entitlement"
editor="$app/Contents/MacOS/ar-take-editor"
[[ -x "$editor" && "$(lipo -archs "$editor")" == arm64 ]]
codesign -d --entitlements - "$editor" 2>/dev/null | grep -q "$entitlement"
if codesign -d --entitlements - "$editor" 2>/dev/null | grep -q 'device.audio-input'; then
  echo "The editor must not request microphone access" >&2
  exit 1
fi
if codesign -d --entitlements - "$app" 2>/dev/null | grep -q "$entitlement"; then
  echo "Library validation must stay enabled in the main app" >&2
  exit 1
fi
otool -L "$app/Contents/MacOS/Audio Recorder" | grep '@rpath/Sparkle.framework/'

out="$work/dist"
SPARKLE_PRIVATE_KEY="$(cat "$work/private")" scripts/package-update.sh "$app" "$out"
(cd "$out" && shasum -c SHA256SUMS)
zip="audio-recorder-$version-macos-arm64.zip"
url="$(xmllint --xpath 'string(//enclosure/@url)' "$out/appcast.xml")"
[[ "$url" == "https://github.com/$RELEASE_REPO/releases/download/v$version/$zip" ]]
ditto -x -k "$out/$zip" "$work/unpacked"
codesign --verify --deep --strict "$work/unpacked/Audio Recorder.app"
sed -i '' 's|github.com/example/|github.com/invalid/|' "$out/appcast.xml"
if "$sparkle/bin/sign_update" --verify --ed-key-file "$work/private" "$out/appcast.xml" >/dev/null 2>&1; then
  echo "Tampered appcast was accepted" >&2
  exit 1
fi
if SPARKLE_PRIVATE_KEY="$(openssl rand -base64 32)" scripts/package-update.sh "$app" "$work/wrong" >"$work/log" 2>&1; then
  echo "Mismatched signing key was accepted" >&2
  exit 1
fi
grep -q 'Missing archive signature' "$work/log"
echo "Update checks passed"

# Use the same disposable key and package layout as a two-platform release.
mkdir "$work/windows"
name="audio-recorder-$version-windows-x64"
python3 - "$work/windows/$name" <<'PY'
from pathlib import Path
import sys
import zipfile

stem = sys.argv[1]
exe = Path(stem + ".exe")
exe.write_bytes(b"synthetic update")
with zipfile.ZipFile(stem + ".zip", "w") as archive:
    archive.write(exe, "Audio Recorder.exe")
    for path in [Path("NOTICE"), Path("LICENSE-APACHE"), Path("LICENSE-MIT"),
                 Path("crates/app/assets/icons/LICENSE-Lucide.txt"), *Path("crates/app/assets/fonts").glob("*.txt")]:
        archive.write(path, "Licenses/" + path.name)
PY
SPARKLE_PRIVATE_KEY="$(cat "$work/private")" SPARKLE_PUBLIC_KEY="$(cat "$work/public")" \
  scripts/package-windows-update.sh "$version" "$work/windows" "$out"
[[ -s "$out/windows-x64.json" ]]
printf 'altered' >> "$work/windows/$name.exe"
if SPARKLE_PRIVATE_KEY="$(cat "$work/private")" SPARKLE_PUBLIC_KEY="$(cat "$work/public")" \
  scripts/package-windows-update.sh "$version" "$work/windows" "$out" >"$work/log" 2>&1; then
  echo "Mismatched Windows binary was accepted" >&2
  exit 1
fi
grep -q 'Windows ZIP and update executable differ' "$work/log"
echo "Windows update packaging checks passed"
