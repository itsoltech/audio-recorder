# Publishing macOS and Windows releases

The private source repository builds the app. A separate public repository
hosts the downloads. The download repository is
[nixuuu/audio-recorder-releases](https://github.com/nixuuu/audio-recorder-releases).
Each public tag points to a commit in the public repository, so the source
archives GitHub adds to a release contain only that repository's files.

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

Run **Actions → CI → Run workflow** on `main` to verify the public repository,
the update settings, macOS packaging and native Windows tests. This run uses
disposable signing keys and does not read release secrets or upload binaries.
On pull requests, Windows runs `cargo clippy --workspace --all-targets --locked`
to avoid linking all tests. Main and release builds run the Windows tests.
Only a version tag pushed to the private repository starts the release workflow.

## One-time setup

1. Create a public repository for releases and initialize it with a README.
   Put installation instructions there. Keep application source and build
   credentials in the private project. Set the private repository's
   `RELEASE_REPO` Actions variable to `nixuuu/audio-recorder-releases`.
   Create a `release` environment in the private repository, with deployments
   restricted to tags matching `v*.*.*`.
2. Create a fine-grained GitHub token restricted to that public repository
   with **Contents → Read and write**. The private repository's built-in
   token cannot publish there.
3. Keep the existing Sparkle signing key and feed URLs across releases.
   Both platforms use the same Ed25519 key. The release job requires
   `SPARKLE_PUBLIC_KEY` to match the Windows updater's pinned key
   `qnFEEtqFoGavFw+evenfC7Udpmpi1WCXwH6mFI3/z5o=` and verifies the Windows
   signature with that public key before publishing.

   For a new, independent distribution only, generate a signing key on a
   trusted Mac, back it up securely and change the pinned key and release
   repository in the Windows client and workflow. Run the following commands
   in the private checkout to set the public variable and send the private
   key directly to the release environment via GitHub CLI.

   ```sh
   tools="$(scripts/fetch-sparkle.sh)/bin"
   "$tools/generate_keys" --account nixuuu.audio-recorder.releases
   gh variable set SPARKLE_PUBLIC_KEY --body "$("$tools/generate_keys" --account nixuuu.audio-recorder.releases -p)"
   (
     set -eu
     umask 077
     work="$(mktemp -d)"
     trap 'rm -rf "$work"' EXIT
     "$tools/generate_keys" --account nixuuu.audio-recorder.releases -x "$work/signing.key"
     gh secret set --env release SPARKLE_PRIVATE_KEY < "$work/signing.key"
   )
   ```

4. Configure these secrets in the private repository’s **release** environment.
   Restrict who can push release tags and change the workflow. Use a
   Developer ID Application certificate with its private key and an App Store
   Connect team API key with access to notarization.

| Secret | Value |
| --- | --- |
| `RELEASE_TOKEN` | Fine-grained token from step 2 |
| `SPARKLE_PRIVATE_KEY` | Export from step 3, already Base64 encoded |
| `MACOS_CERTIFICATE_P12_BASE64` | Password-protected Developer ID .p12 file, Base64 encoded |
| `MACOS_CERTIFICATE_PASSWORD` | Password for the .p12 file |
| `APPLE_API_KEY_P8_BASE64` | App Store Connect .p8 file, Base64 encoded |
| `APPLE_API_KEY_ID` | API key ID |
| `APPLE_API_ISSUER_ID` | Team issuer UUID |

For a local macOS build with the update menu, set `RELEASE_REPO` and
`SPARKLE_PUBLIC_KEY` in the environment when running
`scripts/bundle-macos.sh`. Only the public key is embedded in the app.

## Publish a version

Write public release notes in `docs/releases/vX.Y.Z.md`. The workflow uses
generic installation instructions if the file is absent or empty.
Set `[workspace.package].version` in the root `Cargo.toml`, refresh
`Cargo.lock` with `cargo check --workspace`, and commit the changes.
Push a matching stable tag to the private repository. For example, for
version `0.1.0` run `git tag v0.1.0` followed by `git push origin v0.1.0`.
Pushing the tag starts [the release workflow](../.github/workflows/release.yml).

CI tests both platforms. On tag pushes the x64 Windows runner also runs
`scripts/bundle-windows.ps1` and passes the portable ZIP and raw EXE to the
macOS release job as a private workflow artifact. The Windows runner has no
release secrets. The release job checks the artifact digest, rejects mismatched
tags, private destinations and versions that do not increase, then signs,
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
