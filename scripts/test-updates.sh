#!/usr/bin/env bash
# Offline after fetching the pinned SDK and Cargo dependencies. Never use
# the developer's keychain or publish the test build.
set -euo pipefail
cd "$(dirname "$0")/.."
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
export RELEASE_REPO=itsoltech/audio-recorder
export MACOS_SIGNING_IDENTITY=-
sparkle="$(scripts/fetch-sparkle.sh)"

# Drive the actual delegate against a fake Sparkle controller. This test
# has no run loop, so queued alert blocks and real timers never fire.
clang -fobjc-arc -Icrates/app/src -F"$sparkle" -framework Sparkle -framework AppKit \
  -Wl,-rpath,"$sparkle" -x objective-c -o "$work/check" - <<'OBJC'
#import <Sparkle/Sparkle.h>
#include <assert.h>
#include <string.h>

static int probes, checks, errors, available, current, manualAvailable, manualCurrent;
static BOOL startFails;

@interface MockController : NSObject
@property BOOL sessionInProgress;
@end
@implementation MockController
- (instancetype)initWithStartingUpdater:(BOOL)start updaterDelegate:(id)delegate userDriverDelegate:(id)driver {
    assert(!start && delegate && !driver);
    return [super init];
}
- (SPUUpdater *)updater { return (id)self; }
- (BOOL)startUpdater:(NSError **)error { return !startFails; }
- (BOOL)canCheckForUpdates { return YES; } // Sparkle allows refocusing an open dialog.
- (void)checkForUpdateInformation {
    assert(!self.sessionInProgress);
    self.sessionInProgress = YES;
    probes++;
}
- (void)checkForUpdates:(id)sender {
    if (!self.sessionInProgress) checks++;
    self.sessionInProgress = YES;
}
@end

@interface MockItem : NSObject
@end
@implementation MockItem
- (NSString *)versionString { return @"2.1.0"; }
@end

#define SPUStandardUpdaterController MockController
#import "updates.m"

static void onProbe(const char *version, const char *error) {
    if (error) { assert(*error && !version); errors++; }
    else if (version) { assert(!strcmp(version, "2.1.0")); available++; }
    else current++;
}

static void onManual(const char *version) {
    if (version) { assert(!strcmp(version, "2.1.0")); manualAvailable++; }
    else manualCurrent++;
}

static void finish(ARUpdateDelegate *delegate, SPUUpdateCheck check, NSError *error) {
    controller.sessionInProgress = NO;
    if (error) [delegate updater:controller.updater didAbortWithError:error];
    [delegate updater:controller.updater didFinishUpdateCycleForUpdateCheck:check error:error];
}

int main(void) {
    @autoreleasepool {
        ARUpdateDelegate *delegate = [ARUpdateDelegate new];
        NSError *none = [NSError errorWithDomain:SUSparkleErrorDomain code:SUNoUpdateError userInfo:nil];
        NSError *failed = [NSError errorWithDomain:@"test" code:SUNoUpdateError userInfo:nil];
        SUAppcastItem *item = (id)[MockItem new];
        ARCheckForUpdates(true, onManual);
        assert(!controller && !checks);
        startFails = YES;
        ARProbeForUpdates(onProbe);
        assert(errors == 1 && !probes);
        startFails = NO;
        ARProbeForUpdates(onProbe);
        SPUUpdater *updater = controller.updater;
        NSError *denied = nil;
        assert(![delegate updater:updater mayPerformUpdateCheck:SPUUpdateCheckUpdatesInBackground error:&denied]);
        assert(denied);
        assert([delegate updater:updater mayPerformUpdateCheck:SPUUpdateCheckUpdateInformation error:NULL]);
        assert([delegate updater:updater mayPerformUpdateCheck:SPUUpdateCheckUpdates error:NULL]);
        NSUInteger first = activeProbe;
        ARProbeForUpdates(onProbe);
        assert(probes == 1 && errors == 2);
        [delegate updater:updater didFindValidUpdate:item];
        finish(delegate, SPUUpdateCheckUpdateInformation, nil);
        assert(available == 1 && !manualAvailable);
        ARProbeForUpdates(onProbe);
        probeTimeout(first);
        [delegate updaterDidNotFindUpdate:updater];
        finish(delegate, SPUUpdateCheckUpdateInformation, none);
        assert(current == 1 && errors == 2 && !manualCurrent);
        ARProbeForUpdates(onProbe);
        finish(delegate, SPUUpdateCheckUpdateInformation, failed);
        ARProbeForUpdates(onProbe);
        finish(delegate, SPUUpdateCheckUpdateInformation, nil);
        assert(errors == 4 && current == 1);
        ARProbeForUpdates(onProbe);
        probeTimeout(activeProbe);
        ARCheckForUpdates(false, onManual);
        [delegate updater:updater didFindValidUpdate:item];
        finish(delegate, SPUUpdateCheckUpdateInformation, nil);
        assert(errors == 5 && available == 1 && !checks && !manualAvailable);

        ARCheckForUpdates(false, onManual);
        ARProbeForUpdates(onProbe);
        assert(errors == 6 && probes == 5);
        [delegate updater:updater didFindValidUpdate:item];
        ARCheckForUpdates(false, onManual);
        finish(delegate, SPUUpdateCheckUpdates, nil);
        ARCheckForUpdates(false, onManual);
        [delegate updaterDidNotFindUpdate:updater];
        finish(delegate, SPUUpdateCheckUpdates, none);
        ARCheckForUpdates(false, onManual);
        finish(delegate, SPUUpdateCheckUpdates, failed);
        assert(checks == 3 && manualAvailable == 1 && manualCurrent == 1);

        assert(ARBeginSession() && ARBeginSession());
        AREndSession();
        ARCheckForUpdates(false, onManual);
        assert(checks == 3);
        ARProbeForUpdates(onProbe);
        finish(delegate, SPUUpdateCheckUpdateInformation, none);
        assert(probes == 6 && current == 2 && errors == 6);
        assert(![delegate updaterShouldRelaunchApplication:updater]);
        AREndSession();
        assert([delegate updaterShouldRelaunchApplication:updater]);
        ARProbeForUpdates(onProbe);
        assert(probes == 6 && errors == 7);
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
[[ "$(plutil -extract SUFeedURL raw "$plist")" == "https://github.com/$RELEASE_REPO/releases/latest/download/appcast.xml" ]]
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
sed -i '' 's|https://github\.com/|https://invalid.test/|' "$out/appcast.xml"
grep -qF "https://invalid.test/$RELEASE_REPO/" "$out/appcast.xml"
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
