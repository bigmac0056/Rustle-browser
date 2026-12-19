"""Read GitHub metadata only. Never run a PR checkout with a write token."""
import base64
import json
import os
import re
import subprocess
import tomllib
from pathlib import Path

ALLOWED = {"itoa", "log", "memchr", "smallvec"}


def patch_only(old, new):
    before, after = tomllib.loads(old), tomllib.loads(new)
    a, b = before.pop("package"), after.pop("package")
    if before != after or len(a) != len(b):
        return False
    changed = [(x, y) for x, y in zip(a, b) if x != y]
    if len(changed) != 1:
        return False
    x, y = changed[0]
    if x["name"] not in ALLOWED or x.get("source") != "registry+https://github.com/rust-lang/crates.io-index":
        return False
    versions = [item.pop("version") for item in (x, y)]
    if not all(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", v) for v in versions):
        return False
    start, end = [list(map(int, v.split("."))) for v in versions]
    return (start[:2] == end[:2] and start < end
            and x.pop("checksum") != y.pop("checksum") and x == y)


def main():
    repo = os.environ["GITHUB_REPOSITORY"]
    base = os.environ["GITHUB_SHA"]

    def api(path, *args):
        return json.loads(subprocess.check_output(["gh", "api", f"repos/{repo}/{path}", *args]))

    for row in api("pulls?state=open&base=main&per_page=100"):
        if row["user"]["login"] != "dependabot[bot]":
            continue
        number = row["number"]
        pr = api(f"pulls/{number}")
        head = pr["head"]["sha"]
        if (pr["draft"] or pr["base"]["sha"] != base or pr["changed_files"] != 1
                or pr["head"]["repo"]["full_name"] != repo
                or not pr["head"]["ref"].startswith("dependabot/cargo/")
                or pr["mergeable_state"] != "clean"
                or api(f"pulls/{number}/files")[0]["filename"] != "Cargo.lock"):
            continue
        commit = api(f"commits/{head}")
        if [p["sha"] for p in commit["parents"]] != [base] or (commit["author"] or {}).get("login") != "dependabot[bot]":
            continue
        lock = api(f"contents/Cargo.lock?ref={head}")
        if not patch_only(Path("Cargo.lock").read_text(), base64.b64decode(lock["content"]).decode()):
            continue
        runs = api(f"actions/workflows/autonomous.yml/runs?event=pull_request&head_sha={head}")["workflow_runs"]
        if not runs or runs[0]["conclusion"] != "success":
            continue
        if api("commits/main")["sha"] != base:
            return
        result = api(f"pulls/{number}/merge", "-X", "PUT", "-f", f"sha={head}", "-f", "merge_method=squash")
        if result["merged"]:
            # Push events from GITHUB_TOKEN don't trigger another workflow.
            subprocess.run(["gh", "workflow", "run", "autonomous.yml", "--ref", "main"], check=True)
            return


if __name__ == "__main__":
    main()
