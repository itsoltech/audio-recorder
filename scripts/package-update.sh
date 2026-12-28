#!/usr/bin/env bash
# Package the final (stapled for distribution) bundle. Do not modify the ZIP
# after this step: both its exact bytes and the appcast are signed.
set -euo pipefail
key="${SPARKLE_PRIVATE_KEY:?Missing Sparkle signing key}"
unset SPARKLE_PRIVATE_KEY
app="${1:?Expected a bundle path}"
out="${2:?Expected a new output directory}"
tools="$(scripts/fetch-sparkle.sh)/bin"
plist="$app/Contents/Info.plist"
version="$(plutil -extract CFBundleVersion raw "$plist")"
base="https://github.com/${RELEASE_REPO:?}/releases"
[[ "$(plutil -extract SUFeedURL raw "$plist")" == "$base/latest/download/appcast.xml" ]] || {
  echo "Bundle feed does not match the release destination" >&2
  exit 1
}
codesign --verify --deep --strict "$app"
executable="$(plutil -extract CFBundleExecutable raw "$plist")"
[[ "$(lipo -archs "$app/Contents/MacOS/$executable")" == arm64 ]]
mkdir "$out"
zip="audio-recorder-$version-macos-arm64.zip"
ditto -c -k --keepParent "$app" "$out/$zip"
printf '%s' "$key" | "$tools/generate_appcast" --ed-key-file - --maximum-deltas 0 \
  --download-url-prefix "$base/download/v$version/" "$out"

# generate_appcast only warns and omits the archive signature for a mismatched key.
feed="$out/appcast.xml"
signature="$(xmllint --xpath 'string(//enclosure/@*[local-name()="edSignature"])' "$feed")"
[[ -n "$signature" ]] || { echo "Missing archive signature. Check the Sparkle key pair." >&2; exit 1; }
printf '%s' "$key" | "$tools/sign_update" --ed-key-file - --verify "$feed"
printf '%s' "$key" | "$tools/sign_update" --ed-key-file - --verify "$out/$zip" "$signature"
(cd "$out" && shasum -a 256 "$zip" > SHA256SUMS)
