"""Validate the public release repository, tag and update version before signing."""

import json
import os
import re
import subprocess
import sys
from pathlib import Path

REPOSITORY = "itsoltech/audio-recorder"


def version(tag):
    if not re.fullmatch(r"v[0-9]+\.[0-9]+\.[0-9]+", tag):
        sys.exit(f"Expected a stable vX.Y.Z tag, got {tag!r}")
    return tuple(map(int, tag[1:].split(".")))


def check(tag, repo):
    proposed = version(tag)
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--locked", "--no-deps", "--format-version=1"]
    ))
    app = next(p for p in metadata["packages"] if p["name"] == "audio-recorder")
    if tag != "v" + app["version"]:
        sys.exit(f"Tag {tag} does not match Cargo version {app['version']}")
    if repo != REPOSITORY or repo != os.environ["GITHUB_REPOSITORY"]:
        sys.exit(f"Only {REPOSITORY} can publish updates")
    if f'"/{repo}/releases/' not in Path("crates/app/src/windows_update/http.rs").read_text():
        sys.exit("Release destination must match the Windows updater")
    endpoint = f"repos/{repo}"
    destination = json.loads(subprocess.check_output(["gh", "api", endpoint]))
    if destination["visibility"] != "public":
        sys.exit("The release repository must be public")
    if destination["full_name"] != repo:
        sys.exit("Unexpected repository redirect")
    comparison = json.loads(subprocess.check_output([
        "gh", "api", f"{endpoint}/compare/{os.environ['GITHUB_SHA']}...{destination['default_branch']}",
    ]))
    if comparison["status"] not in ("ahead", "identical"):
        sys.exit("Release tags must point to a commit on the default branch")
    releases = subprocess.check_output([
        "gh", "api", "--paginate", f"{endpoint}/releases",
        "--jq", ".[] | select(.draft == false and .prerelease == false) | .tag_name",
    ], text=True)
    for existing in releases.splitlines():
        if proposed <= version(existing):
            sys.exit(f"Tag {tag} must be newer than {existing}")


if __name__ == "__main__":
    check(os.environ["GITHUB_REF_NAME"], os.environ["RELEASE_REPO"])
