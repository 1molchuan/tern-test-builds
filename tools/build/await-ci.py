#!/usr/bin/env python3
"""Waits for the CI gate main already runs on a release tag's commit (.github/workflows/tern.yml).

    tools/build/await-ci.py

release.sh and retag push main together with the tag, so the push to main runs
ci.yml on the tagged commit too. Rather than run the same gate twice beside the
builds, the tag's run waits for that run's verdict. Writes `passed=true` to
$GITHUB_OUTPUT when it passes. Writes `passed=false` when the commit has no such
run (tagged without being main's head when pushed) or when the run was cancelled
(a newer push to main superseded it while it waited); tern.yml then runs the gate
itself. Exits 1 when the run fails.

Reads GITHUB_API_URL, GITHUB_REPOSITORY, GITHUB_SHA, GITHUB_OUTPUT and GH_TOKEN
(a token with `actions: read`).
"""

import json
import os
import sys
import time
import urllib.error
import urllib.request

# The push to main and the tag arrive together; GitHub may list main's run a
# little after this job starts.
FIND_FOR = 120
POLL = 30
# Consecutive failed API calls tolerated before giving up.
RETRIES = 10


def get(path: str) -> dict:
    request = urllib.request.Request(
        f"{os.environ['GITHUB_API_URL']}/repos/{os.environ['GITHUB_REPOSITORY']}/{path}",
        headers={
            "Accept": "application/vnd.github+json",
            "Authorization": f"Bearer {os.environ['GH_TOKEN']}",
            "X-GitHub-Api-Version": "2022-11-28",
        },
    )
    failures = 0
    while True:
        try:
            with urllib.request.urlopen(request, timeout=30) as response:
                return json.load(response)
        except (urllib.error.URLError, TimeoutError) as error:
            # Network errors, server errors and rate limits pass; a refused or
            # bad request won't.
            refused = (
                isinstance(error, urllib.error.HTTPError)
                and error.code != 429
                and error.code < 500
            )
            failures += 1
            if refused or failures == RETRIES:
                raise
            print(f"GitHub API: {error}; retrying", file=sys.stderr)
        time.sleep(POLL)


def find(sha: str) -> dict | None:
    """The newest ci.yml run of a push to main on `sha`."""
    runs = get(f"actions/workflows/ci.yml/runs?head_sha={sha}&event=push&branch=main")
    return next(iter(runs["workflow_runs"]), None)


def output(passed: bool) -> None:
    with open(os.environ["GITHUB_OUTPUT"], "a") as out:
        print(f"passed={str(passed).lower()}", file=out)


def main() -> int:
    sha = os.environ["GITHUB_SHA"]
    deadline = time.monotonic() + FIND_FOR
    while (run := find(sha)) is None:
        if time.monotonic() >= deadline:
            print(f"no CI run on main for {sha}: running the gate here")
            output(False)
            return 0
        time.sleep(10)
    print(f"waiting for main's CI run: {run['html_url']}")
    while run["status"] != "completed":
        time.sleep(POLL)
        run = get(f"actions/runs/{run['id']}")
    match run["conclusion"]:
        case "success":
            output(True)
            return 0
        case "cancelled":
            print(f"main's CI run was cancelled: running the gate here ({run['html_url']})")
            output(False)
            return 0
        case conclusion:
            print(f"::error::main's CI run on {sha} ended {conclusion}: {run['html_url']}")
            return 1


if __name__ == "__main__":
    sys.exit(main())
