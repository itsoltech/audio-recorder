# Publishing macOS releases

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

## Verify without publishing

Run **Actions → CI → Run workflow** on `main` to verify the public repository,
the update settings and macOS packaging. CI uses disposable signing keys.
It does not run the release job, read release secrets or upload binaries.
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
3. Generate one Sparkle signing key on a trusted Mac. Back it up securely.
   Keep the same key and feed URL across releases so installed copies can
   authenticate updates. The following commands print the public key and
   send the private key directly to the private repository's Actions secrets
   via GitHub CLI. Run them in the private checkout.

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

For a local build with the update menu, set `RELEASE_REPO` and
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

CI checks the workspace and runs the local packaging test. The release job
rejects mismatched tags, private destinations and versions that do not
increase. It signs the Apple silicon bundle, sends it to Apple for
notarization, staples the ticket and signs the final ZIP and feed with
Sparkle. GitHub CLI uploads the ZIP, `SHA256SUMS` and `appcast.xml` to a
draft before publishing the latest release. A failed upload may leave a
draft to inspect before retrying.

Installed copies read `releases/latest/download/appcast.xml`. Each feed points
to the full archive under `releases/download/vX.Y.Z/`. Keep published files
unchanged and ship corrections as a higher version.
