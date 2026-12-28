"""Reject mismatched tags, private destinations and stale updates before signing."""

import json
import os
import re
import subprocess
import sys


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
    if (not re.fullmatch(r"[a-zA-Z0-9-]+/[a-zA-Z0-9_.-]+", repo)
            or repo.lower() == os.environ["GITHUB_REPOSITORY"].lower()):
        sys.exit("Set RELEASE_REPO to a separate public owner/repo")
    endpoint = f"repos/{repo}"
    destination = json.loads(subprocess.check_output(["gh", "api", endpoint]))
    if destination["visibility"] != "public":
        sys.exit("The release repository must be public")
    # GitHub needs an initial commit to attach release tags to.
    subprocess.run(["gh", "api", "--silent", f"{endpoint}/commits?per_page=1"], check=True)
    releases = subprocess.check_output([
        "gh", "api", "--paginate", f"{endpoint}/releases",
        "--jq", ".[] | select(.draft == false and .prerelease == false) | .tag_name",
    ], text=True)
    for existing in releases.splitlines():
        if proposed <= version(existing):
            sys.exit(f"Tag {tag} must be newer than {existing}")


if __name__ == "__main__":
    check(os.environ["GITHUB_REF_NAME"], os.environ["RELEASE_REPO"])
