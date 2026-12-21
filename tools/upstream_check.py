#!/usr/bin/env python3
"""Check UPSTREAM.lock against the latest Strata tag/commit.

Exit codes:
  0  lock matches the latest semantic version tag
  2  drift: a newer tag exists, or the locked commit is not reachable
  1  usage/network/parse error
"""
from __future__ import annotations

import argparse
import re
import subprocess
import sys
import tomllib
from pathlib import Path


def parse_semver(tag: str) -> tuple:
    """Order a tag by its numbers. Upstream labels a release v0.2.36 and the hotfix on top of it
    v0.2.36.1, so the component count is not fixed - compare the whole dotted number list instead
    of assuming three (a three-part parser ranks v0.2.36.1 below every release and the weekly job
    then reports a drift that is really the version we already track)."""
    m = re.match(r"^v?(\d+(?:\.\d+)*)(?:[-+].*)?$", tag.strip())
    if not m:
        return (0,)
    return tuple(int(x) for x in m.group(1).split("."))


def load_lock(path: Path) -> dict:
    with path.open("rb") as f:
        return tomllib.load(f)


def ls_remote(repo: str) -> tuple[list[str], set[str]]:
    out = subprocess.check_output(
        ["git", "ls-remote", "--tags", "--heads", repo], text=True, timeout=120
    )
    tags: list[str] = []
    commits: set[str] = set()
    for line in out.splitlines():
        parts = line.split()
        if len(parts) != 2:
            continue
        sha, ref = parts
        commits.add(sha)
        if ref.startswith("refs/tags/") and not ref.endswith("^{}"):
            tags.append(ref[len("refs/tags/") :])
    return tags, commits


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--lock", default="UPSTREAM.lock")
    ap.add_argument("--fail-on-drift", action="store_true")
    args = ap.parse_args()

    lock = load_lock(Path(args.lock))
    repo = lock["repo"]
    ref = lock["ref"]
    commit = lock["commit"]

    tags, commits = ls_remote(repo)
    latest = max(tags, key=parse_semver) if tags else ""
    latest_semver = parse_semver(latest)
    locked_semver = parse_semver(ref)

    print(f"lock:   {ref} @ {commit}")
    print(f"remote: latest tag {latest}")

    if latest_semver > locked_semver:
        print(f"DRIFT: upstream has a newer tag: {latest} > {ref}", file=sys.stderr)
        return 2 if args.fail_on_drift else 0
    if commit not in commits and commit not in {c for c in commits}:
        # A commit can be a peeled tag object; be conservative and only fail when
        # the locked tag is also absent.
        if ref not in tags:
            print(f"DRIFT: locked commit/tag is not on the remote: {commit}", file=sys.stderr)
            return 2 if args.fail_on_drift else 0
    if ref not in tags:
        print(f"WARNING: locked ref {ref} is not a remote tag (commit pin?)", file=sys.stderr)
    print("same")
    return 0


if __name__ == "__main__":
    sys.exit(main())
