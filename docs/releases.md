# Publishing macOS and Windows releases

[itsoltech/audio-recorder](https://github.com/itsoltech/audio-recorder) hosts
the source, releases and both signed update feeds. Each release uses an
existing tag on the default branch. The signing job has read-only repository
access. Only the final publish job receives a short-lived GitHub Actions
token with `contents: write`. No personal access token is required.

## Local test

On Apple silicon, run `scripts/test-updates.sh` from the workspace root.
It builds a temporary debug bundle with disposable keys, checks the restart
guard, verifies the signed ZIP and feed, and tests failures for a changed
feed and a mismatched key. It performs no publication or notarization.
The first run downloads the pinned Sparkle archive and checks its SHA-256.

On Windows 11 x64, use Developer PowerShell with the MSVC Rust toolchain,
Windows SDK and CMake. Run `cargo test --workspace --locked` and
`.\scripts\bundle-windows.ps1`. Extract the ZIP under `target` into a local
folder you can write to, keep `Licenses` beside `Audio Recorder.exe` and run
the app without administrator privileges. The executable has **no Authenticode
signature**. Windows may show an unknown publisher warning. The Ed25519
signature protects in-app updates and does not establish a Windows publisher
identity for the initial download.

## Verify without publishing

Run **Actions → CI → Run workflow** on `main` to verify repository visibility,
the update settings, macOS packaging and native Windows tests. CI uses
disposable keys. Pull requests never need signing credentials.
Run `python3 -B scripts/test-check-release.py` to test the release checks offline.

## Signing and access

Restrict creation of `v*.*.*` tags to release maintainers. Keep the
`release` environment restricted to version tags. Review every change to
the release workflow, packaging scripts and build inputs before tagging.
The release workflow derives `RELEASE_REPO` from `github.repository`.
Keep the repository variable `SPARKLE_PUBLIC_KEY` equal to the key in
the Windows updater, `qnFEEtqFoGavFw+evenfC7Udpmpi1WCXwH6mFI3/z5o=`.
Existing installations trust this key on both platforms.

Keep these six secrets in the **release** environment.

| Secret | Value |
| --- | --- |
| `SPARKLE_PRIVATE_KEY` | Existing Ed25519 signing key exported by Sparkle |
| `MACOS_CERTIFICATE_P12_BASE64` | Password-protected Developer ID Application .p12 with its private key, Base64 encoded |
| `MACOS_CERTIFICATE_PASSWORD` | Password for the .p12 file |
| `APPLE_API_KEY_P8_BASE64` | App Store Connect team API private key, Base64 encoded |
| `APPLE_API_KEY_ID` | API key ID |
| `APPLE_API_ISSUER_ID` | Team issuer UUID |

For a local macOS build with the update menu, set
`RELEASE_REPO=itsoltech/audio-recorder` and the public `SPARKLE_PUBLIC_KEY`
when running `scripts/bundle-macos.sh`. Keep the app ID, signing identity
and update signing key consistent with previously distributed builds.

## Publish a version

Write public release notes in `docs/releases/vX.Y.Z.md`. The workflow uses
generic installation instructions if the file is absent or empty.
Set `[workspace.package].version` in the root `Cargo.toml`, refresh
`Cargo.lock` with `cargo check --workspace`, and commit the changes.
Push `main` first, then create and push the matching stable tag
to start [the release workflow](../.github/workflows/release.yml).
For example, after preparing version `1.2.3`, run `git tag v1.2.3`
and `git push origin v1.2.3`. Never move an existing release tag.

CI tests both platforms. On tag pushes the x64 Windows runner also runs
`scripts/bundle-windows.ps1` and passes the portable ZIP and raw EXE to the
macOS release job as a workflow artifact. The Windows runner has no
release secrets. The release job checks the artifact digest, rejects mismatched
tags, unexpected destinations and versions that do not increase, then signs,
notarizes and staples the Apple silicon app.

GitHub CLI uploads all six files to one draft before publishing it as the
latest release. A failed upload may leave a draft to inspect before retrying.

| Asset | Purpose |
| --- | --- |
| `audio-recorder-X.Y.Z-macos-arm64.zip` | macOS installation and Sparkle updates |
| `appcast.xml` | Signed Sparkle feed with the signed macOS ZIP |
| `audio-recorder-X.Y.Z-windows-x64.zip` | First Windows installation, including licenses |
| `audio-recorder-X.Y.Z-windows-x64.exe` | In-app replacement, byte-identical to the EXE inside the ZIP |
| `windows-x64.json` | Signed Windows update manifest |
| `SHA256SUMS` | SHA-256 checksums of both ZIPs, the EXE and Windows manifest |

Installed copies fetch `appcast.xml` or `windows-x64.json` from
`releases/latest/download/`. The Windows manifest contains the exact JSON
bytes in `payload` and their detached Ed25519 `signature`, both in standard
padded Base64. The signed fields identify the app, target, version without
`v`, EXE length in bytes and lowercase SHA-256 of the EXE. The client
verifies the signature before reading these fields, then checks the downloaded
executable against the signed length and digest. Both platforms download
versioned binaries from `releases/download/vX.Y.Z/`. Keep published files
unchanged and ship corrections as a higher version.

## One-time update for older installations

Releases through 0.6.1 use
[nixuuu/audio-recorder-releases](https://github.com/nixuuu/audio-recorder-releases).
The 0.6.1 downloads copied here are byte-for-byte identical, so their
embedded update URLs and signed appcast still point to the original repository.

Version **0.6.2** switches both platforms to the new repository.
For this version only, after publishing to itsoltech, run
the [legacy workflow](https://github.com/nixuuu/audio-recorder-releases/actions/workflows/bridge.yml)
with that tag and `publish` off. After verification, repeat with `publish` on.
This publishes the same signed files once in the old repository. Windows
versions through 0.6.1 fetch the EXE from that repository even when the new
appcast points to the organization. Keep that release available as the
last update in the old repository. All later releases use this repository alone.

Verify that both old feeds serve the migration version and that the updated
apps check this repository on the next launch. Never edit signed metadata
to change a URL.
