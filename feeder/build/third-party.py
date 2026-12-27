#!/usr/bin/env python3
"""Lists the Rust crates built into oceania-feeder, with their licences, for the downloads.

Run in the feeder's build image once the build has fetched the crates. `make feeder`, for Linux:
    third-party.py <feeder dir> > THIRD-PARTY-oceania-feeder.txt
`make feeder-windows` names its target instead:
    third-party.py <feeder dir> x86_64-pc-windows-gnu > THIRD-PARTY-oceania-feeder-windows.txt
Only the crates compiled into the programs count (normal dependencies for the targets);
build-dependencies and dev-dependencies aren't shipped. The crates' licence files follow in full,
each distinct text once with the crates that carry it; a crate without one is listed with a link.
"""
import json
import os
import subprocess
import sys

TARGETS = ["x86_64-unknown-linux-musl", "aarch64-unknown-linux-musl", "armv7-unknown-linux-musleabihf"]
LICENCE_PREFIXES = ("license", "licence", "copying", "notice", "copyright", "unlicense")


def metadata(feeder_dir, target):
    out = subprocess.run(
        ["cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target],
        cwd=feeder_dir, check=True, capture_output=True, text=True,
    ).stdout
    return json.loads(out)


def shipped(meta):
    """The package ids reachable from the workspace through normal dependencies."""
    nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
    todo = list(meta["workspace_members"])
    seen = set()
    while todo:
        pid = todo.pop()
        if pid in seen:
            continue
        seen.add(pid)
        for dep in nodes[pid]["deps"]:
            if any(k["kind"] is None for k in dep["dep_kinds"]):
                todo.append(dep["pkg"])
    return seen - set(meta["workspace_members"])


def main():
    feeder_dir = sys.argv[1]
    targets = sys.argv[2:] or TARGETS
    builds = "Linux builds" if targets == TARGETS else "builds for " + ", ".join(targets)
    packages = {}
    for target in targets:
        meta = metadata(feeder_dir, target)
        by_id = {p["id"]: p for p in meta["packages"]}
        for pid in shipped(meta):
            p = by_id[pid]
            packages[(p["name"], p["version"])] = p
    w = sys.stdout.write
    title = f"Third-party software in oceania-feeder ({builds})"
    w(title + "\n")
    w("=" * len(title) + "\n\n")
    w("oceania-feeder is built with these Rust crates. Each is listed with its licence (SPDX) and\n")
    w("source; their licence texts follow.\n\n")
    for (name, version), p in sorted(packages.items()):
        w(f"{name} {version}  {p.get('license') or '(see its licence file)'}  {p.get('repository') or ''}\n")
    # Each distinct licence text once, with the crates that carry it.
    texts = {}  # text -> list of "crate version (file)"
    missing = []
    for (name, version), p in sorted(packages.items()):
        root = os.path.dirname(p["manifest_path"])
        files = sorted(f for f in os.listdir(root) if f.lower().startswith(LICENCE_PREFIXES)
                       and os.path.isfile(os.path.join(root, f)))
        if p.get("license_file"):
            lf = os.path.relpath(os.path.join(root, p["license_file"]), root)
            if os.path.isfile(os.path.join(root, lf)) and lf not in files:
                files.append(lf)
        if not files:
            missing.append(f"{name} {version} ({p.get('license')}): https://crates.io/crates/{name}/{version}")
        for f in files:
            with open(os.path.join(root, f), encoding="utf-8", errors="replace") as fh:
                text = fh.read().strip()
            texts.setdefault(text, []).append(f"{name} {version} ({f})")
    if missing:
        w("\nCrates without a licence file of their own (their licence is the SPDX expression above):\n")
        for m in missing:
            w(f"  {m}\n")
    for text, users in texts.items():
        w("\n" + "=" * 78 + "\n")
        for u in users:
            w(f"{u}\n")
        w("=" * 78 + "\n\n" + text + "\n")
    print(f"{len(packages)} crates", file=sys.stderr)


if __name__ == "__main__":
    main()
