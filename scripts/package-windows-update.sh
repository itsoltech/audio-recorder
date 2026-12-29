#!/usr/bin/env bash
# Run on the signing Mac after package-update.sh has created SHA256SUMS.
set -euo pipefail
key="${SPARKLE_PRIVATE_KEY:?Missing Sparkle signing key}"
unset SPARKLE_PRIVATE_KEY
public="${SPARKLE_PUBLIC_KEY:?Missing Sparkle public key}"
version="${1:?Expected a version without v}"
input="${2:?Expected the Windows artifact directory}"
out="${3:?Expected the macOS distribution directory}"
[[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ && -f "$out/SHA256SUMS" ]] || {
  echo "Expected version X.Y.Z and an existing SHA256SUMS" >&2
  exit 1
}
name="audio-recorder-$version-windows-x64"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT
cp "$input/$name.zip" "$input/$name.exe" "$out/"

# The first install and in-app update must deliver the same executable.
python3 - "$out/$name" "$version" > "$work/payload.json" <<'PY'
import hashlib
import json
from pathlib import Path
import sys
from zipfile import ZipFile

name, version = sys.argv[1:]
if any(str(int(part)) != part or int(part) > 0xffffffff for part in version.split(".")):
    sys.exit("Windows update versions need three canonical u32 components")
binary = Path(name + ".exe")
if not 1 <= binary.stat().st_size <= 256 * 1024 * 1024:
    sys.exit("Windows update executable must be between 1 byte and 256 MiB")
exe = binary.read_bytes()
licenses = [Path("NOTICE"), Path("LICENSE-APACHE"), Path("LICENSE-MIT"),
            Path("crates/app/assets/icons/LICENSE-Lucide.txt"),
            *Path("crates/app/assets/fonts").glob("*.txt")]
expected = {"Licenses/" + path.name: path for path in licenses}
with ZipFile(name + ".zip") as archive:
    files = [item for item in archive.infolist() if not item.is_dir()]
    members = {item.filename.replace("\\", "/"): item for item in files}
    if len(files) != len(members) or members.keys() != expected.keys() | {"Audio Recorder.exe"}:
        sys.exit("Unexpected Windows ZIP contents. Check the executable and licenses.")
    if archive.read(members["Audio Recorder.exe"]) != exe:
        sys.exit("Windows ZIP and update executable differ")
    for member, path in expected.items():
        if archive.read(members[member]).replace(b"\r\n", b"\n") != path.read_bytes().replace(b"\r\n", b"\n"):
            sys.exit(f"Incorrect license in Windows ZIP: {member}")

json.dump({"app": "dev.audio-recorder.app", "target": "x86_64-pc-windows-msvc",
           "version": version, "length": len(exe), "sha256": hashlib.sha256(exe).hexdigest()},
          sys.stdout, separators=(",", ":"))
PY

sign="$(scripts/fetch-sparkle.sh)/bin/sign_update"
signature="$(printf '%s' "$key" | "$sign" --ed-key-file - -p "$work/payload.json")"
unset key
# Verify against the public key pinned by the client, independently of Sparkle.
swift - "$work/payload.json" "$signature" "$public" > "$out/windows-x64.json" <<'SWIFT'
import CryptoKit
import Foundation
let args = CommandLine.arguments
let payload = try Data(contentsOf: URL(fileURLWithPath: args[1]))
guard let signature = Data(base64Encoded: args[2]),
      let rawKey = Data(base64Encoded: args[3]),
      let key = try? Curve25519.Signing.PublicKey(rawRepresentation: rawKey),
      key.isValidSignature(signature, for: payload) else {
    FileHandle.standardError.write(Data("Invalid Windows update signature or public key\n".utf8))
    exit(1)
}
let envelope = ["payload": payload.base64EncodedString(), "signature": signature.base64EncodedString()]
FileHandle.standardOutput.write(try JSONEncoder().encode(envelope))
SWIFT

cd "$out"
shasum -a 256 "$name.zip" "$name.exe" windows-x64.json >> SHA256SUMS
shasum -a 256 -c SHA256SUMS
